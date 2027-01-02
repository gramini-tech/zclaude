//! What has gone on for so long that a page brings it in several steps.

use serde_json::{Value, json};

use super::machines::Joined;
use super::told::THEN;
use crate::agui::event::Role;
use crate::inbox::chat::Chat;
use crate::inbox::post::{By, Post, What};
use crate::inbox::scribe::{Scribe, message};
use crate::session::block::Block;
use crate::session::event::{Body, Opened};
use crate::session::log::Writer;
use crate::session::log::testkit::opened;

/// So much was said in `s1` before all that, one word every ten minutes, that a page brings it in
/// several steps. Only the first post names the lighthouse.
pub(super) fn holds_a_long_talk(chat: &Chat) {
    const SAID: u64 = 900;
    let posts = (0..SAID).map(|n| {
        let words = match n {
            0 => "The lighthouse has the longest record.".to_owned(),
            n => format!(
                "Reading {n}: the height at noon was {}.{} m.",
                n % 3,
                n % 10
            ),
        };
        let id = format!("long{n}");
        let message = message(&id.as_str().into(), Role::User, &[Block::text(words)]);
        let by = By::You {
            at: "browser".into(),
        };
        let at = THEN - (SAID - n) * 600_000;
        Post::new(
            id.as_str().into(),
            "s1".into(),
            at,
            by,
            What::Message { message },
        )
    });
    chat.post(posts.collect()).unwrap();
}

/// A session of which each event is in its log, and what it says in the inbox.
struct Work<'a> {
    chat: &'a Chat,
    log: Writer,
    scribe: Scribe,
}

impl Work<'_> {
    /// One event a second, from `THEN` on.
    fn logs(&mut self, body: Value) {
        let body = serde_json::from_value::<Body>(body).unwrap();
        let at = THEN + self.log.last() * 1_000;
        let event = self.log.append_at(at, body, None).unwrap();
        let posts = self.scribe.take(&event, self.chat);
        self.chat.post(posts).unwrap();
    }

    fn replies(&mut self, id: &str, stop: &str, part: &Value) {
        self.logs(
            json!({ "event": "replied", "id": id, "upto": 0, "stop": stop, "parts": [part] }),
        );
    }

    /// What you asked for, ten months that it read for it, and what it says of them.
    fn turn(&mut self, n: u32) {
        let said = format!("say{n}");
        let words = json!([{ "kind": "text", "text": format!("Read year {n}") }]);
        let by = json!({ "is": "owner", "at": "browser" });
        self.logs(json!({ "event": "said", "id": said, "by": by, "content": words }));
        for month in 1..=10 {
            let call = format!("c{n}.{month}");
            let input = json!({ "command": format!("heights --year {n} --month {month}") });
            let asks = json!({ "type": "tool_use", "id": call, "name": "sh", "input": input });
            self.replies(&format!("r{call}"), "calls", &asks);
            let shown = json!([{ "kind": "text", "text": "2.1\n2.0\n1.8" }]);
            self.logs(json!({ "event": "ran", "call": call, "how": "ok", "shown": shown }));
        }
        let gives =
            json!({ "type": "text", "text": format!("Year {n} is read, ten months of it.") });
        self.replies(&format!("end{n}"), "done", &gives);
        self.logs(json!({ "event": "ended", "said": [said], "how": "done" }));
    }
}

/// The session `long` has worked through so many years that a page begins with its last steps.
pub(super) fn holds_a_long_work(at: &Joined) {
    const YEARS: u32 = 250;
    let of = Opened {
        cwd: at.machine.work(),
        ..opened("long")
    };
    let chat = at.links().inbox_or().unwrap();
    let mut work = Work {
        chat: &chat,
        log: Writer::open(&at.home, of.clone()).unwrap(),
        scribe: Scribe::of(of, None, String::new()),
    };
    (1..=YEARS).for_each(|year| work.turn(year));
}
