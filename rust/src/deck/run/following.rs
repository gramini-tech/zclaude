//! A session's events for the screen, read on a thread of their own.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};

use serde_json::Value;

use super::Dial;
use crate::deck::Msg;
use crate::harness::Delta;
use crate::session::event::Event;
use crate::session::ids::SessionId;
use crate::session::talk::{self, Heard};

/// What a `data:` line of the event stream is: an event, or words on their way.
fn streamed(value: Value) -> Option<Msg> {
    if value.get("seq").is_some() {
        serde_json::from_value::<Event>(value)
            .ok()
            .map(|e| Msg::Event(Box::new(e)))
    } else {
        serde_json::from_value::<Delta>(value).ok().map(Msg::Delta)
    }
}

/// Follow a session from its first event until nobody listens.
fn follow(dial: &Dial, id: &SessionId, to: &std::sync::mpsc::SyncSender<Msg>) {
    let mut after = 0;
    let ended = talk::listen(&**dial, id, &mut after, &mut |heard| match heard {
        Heard::Here(shown) => {
            to.send(Msg::Shown(shown)).is_ok() && to.send(Msg::Connected(true)).is_ok()
        }
        Heard::Said(value) => streamed(value).is_none_or(|msg| to.send(msg).is_ok()),
        Heard::Away => to.send(Msg::Connected(false)).is_ok(),
    });
    if let Err(error) = ended {
        let _ = to.send(Msg::Notice(error.message));
    }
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
    fn a_data_line_is_an_event_or_words_on_their_way() {
        assert!(matches!(
            streamed(json!({"seq":1,"at_ms":1,"event":"closed"})),
            Some(Msg::Event(_))
        ));
        assert!(matches!(
            streamed(json!({"item":"r","text":"wo"})),
            Some(Msg::Delta(_))
        ));
        assert!(streamed(json!({"odd":true})).is_none());
    }
}
