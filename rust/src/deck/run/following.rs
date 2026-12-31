//! A session's AG-UI stream for the screen, read on a thread of its own.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use serde::Deserialize as _;
use serde_json::Value;

use super::Dial;
use crate::agui::event::{Event, Kind};
use crate::agui::screen::{ours, seq_of};
use crate::deck::Msg;
use crate::session::ids::SessionId;
use crate::session::talk::{self, Heard, Place};

/// How many events back a screen begins that is opened on a long session.
const STRETCH: u64 = 5000;

/// The last event of the log that was told, once one was.
#[derive(Debug, Default)]
struct Told(Option<u64>);

impl Place for Told {
    /// What was told of the last event may have been cut in the middle: it is told again.
    fn call(&self, shown: &Value) -> String {
        let end = shown.pointer("/now/seq").and_then(Value::as_u64);
        let begin = || end.unwrap_or_default().saturating_sub(STRETCH);
        let after = self.0.map_or_else(begin, |seq| seq.saturating_sub(1));
        format!("ui?after={after}")
    }

    fn heard(&mut self, said: &Value) {
        let last = Event::deserialize(said)
            .ok()
            .and_then(|event| last_in(&event));
        self.0 = self.0.max(last);
    }

    fn far(&self) -> u64 {
        self.0.unwrap_or_default()
    }
}

fn last_in(event: &Event) -> Option<u64> {
    match &event.is {
        Kind::MessagesSnapshot { messages } => messages.iter().filter_map(seq_of).max(),
        _ => ours(event.metadata.as_ref())?.get("seq")?.as_u64(),
    }
}

/// What the screen is told of what was heard.
fn messages(heard: Heard) -> Vec<Msg> {
    match heard {
        Heard::Here(shown) => vec![Msg::Shown(shown), Msg::Connected(true)],
        Heard::Said(value) => {
            let event = Event::deserialize(value).inspect_err(|error| {
                tracing::warn!(%error, "an event of the stream could not be read");
            });
            let told = event.map(|event| Msg::Told(Box::new(event)));
            told.into_iter().collect()
        }
        Heard::Away => vec![Msg::Connected(false)],
    }
}

/// Follow a session until nobody listens.
fn follow(dial: &Dial, id: &SessionId, to: &SyncSender<Msg>) {
    let tell = |msg| to.send(msg).is_ok();
    let mut take = |heard: Heard| messages(heard).into_iter().all(tell);
    let ended = talk::listen(&**dial, id, &mut Told::default(), &mut take);
    ended.map_or_else(|error| tell(Msg::Notice(error.message)), |()| true);
}

pub(super) fn following(dial: &Dial, id: &SessionId) -> Receiver<Msg> {
    let (tx, rx) = sync_channel(1024);
    let (dial, id) = (Arc::clone(dial), id.clone());
    std::thread::spawn(move || follow(&dial, &id, &tx));
    rx
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_long_session_is_read_from_its_last_stretch_and_after_a_cut_from_the_last_event() {
        let mut place = Told::default();
        let shown = |seq: u64| json!({ "now": { "seq": seq } });
        assert_eq!(place.call(&shown(9)), "ui?after=0");
        assert_eq!(place.call(&shown(STRETCH + 7)), "ui?after=7");
        let marks = |seq: u64| json!({ "cdeck": { "seq": seq } });
        let message = json!({ "id": "a", "role": "user", "metadata": marks(8) });
        place.heard(&json!({ "type": "MESSAGES_SNAPSHOT", "messages": [message] }));
        assert_eq!(place.call(&shown(9)), "ui?after=7");
        let end = json!({ "type": "TEXT_MESSAGE_END", "messageId": "b", "metadata": marks(9) });
        place.heard(&end);
        place.heard(&json!({ "type": "TEXT_MESSAGE_CONTENT", "messageId": "c", "delta": "x" }));
        assert_eq!(place.call(&shown(9)), "ui?after=8");
    }
}
