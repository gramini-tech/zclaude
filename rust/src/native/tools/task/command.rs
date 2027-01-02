//! What a lead has done at a child without the child's model: code there carries it out at the next
//! safe point. What comes of it is the answer to the call, or a fact later where it takes longer.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::native::crew;
use crate::native::facts::tell;
use crate::native::gate::mode::Mode;
use crate::native::team::{self, Coming};
use crate::native::tools::Cx;
use crate::session::block::{Block, say_all};
use crate::session::event::{Body, Event};
use crate::session::ids::{OrderId, SessionId};
use crate::session::journal::Journal;
use crate::session::log::LogError;
use crate::session::options::{EFFORT, MODE, TIER};
use crate::session::order::What;

/// So long the call waits for what comes of it.
const SOON: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 10_000 });
/// The key of the fact about one that takes longer, before the id of its order.
const KEY: &str = "command.";
/// This much of an output is told.
const TOLD_MAX: usize = 16 * 1024;

#[derive(Debug, Deserialize)]
pub(super) struct Given {
    id: String,
    /// The order as the log writes it.
    #[serde(flatten)]
    what: Map<String, Value>,
}

/// The order that is meant, or why there is none.
fn meant(mut what: Map<String, Value>) -> Result<What, String> {
    if what.get("do").and_then(Value::as_str) == Some("rewind") {
        // To before the last words.
        what.entry("to").or_insert(json!(0));
    }
    match serde_json::from_value(Value::Object(what)) {
        Ok(What::Say { .. } | What::Answer { .. }) => {
            Err("That is for its model: `tell` or `answer`.".to_owned())
        }
        Ok(What::List { .. }) => Err("What is on its list is said with `list`.".to_owned()),
        Ok(What::Ran { .. } | What::Other(_)) | Err(_) => Err(
            "`do` is `run` with `command`, `set` with `values`, `compact`, `rewind`, `stop` or `end`."
                .to_owned(),
        ),
        Ok(what) => Ok(what),
    }
}

/// Whether a session in the mode `own` may set a child to these: nobody gives away more than they
/// have.
fn may_set(values: &BTreeMap<String, Value>, own: Mode) -> Result<(), String> {
    let is_known = |key: &String| [TIER, EFFORT, MODE].contains(&key.as_str());
    if let Some(key) = values.keys().find(|key| !is_known(key)) {
        return Err(format!(
            "`{key}` is the user's to set: you can set {TIER}, {EFFORT} and {MODE}."
        ));
    }
    let mode = values.get(MODE).and_then(Value::as_str).and_then(Mode::of);
    match mode.filter(|mode| *mode > own) {
        Some(mode) => Err(format!(
            "You are in the mode {} yourself, so a child does not get {}.",
            own.word(),
            mode.word()
        )),
        None => Ok(()),
    }
}

/// A command as it is spoken of.
fn called(what: &What) -> String {
    let said = match what {
        What::Run { command } => return format!("`{}`", command.trim()),
        What::Set { values } => {
            let set = values.iter().map(|(key, value)| match value.as_str() {
                Some(word) => format!("{key} {word}"),
                None => format!("{key} {value}"),
            });
            return format!("set {}", set.collect::<Vec<_>>().join(", "));
        }
        What::Compact { .. } => "compact",
        What::Rewind { .. } => "rewind",
        _ => "end",
    };
    said.to_owned()
}

/// What came of `said` at a child, in a line, and what there is to read of it.
fn told(said: &str, done: Result<Vec<Block>, String>) -> (String, Option<String>) {
    match done {
        Err(why) => (format!("{said}: {}.", why.trim_end_matches('.')), None),
        Ok(shown) if shown.is_empty() => (format!("{said}: done."), None),
        Ok(shown) => {
            let mut shown = say_all(&shown);
            shown.truncate(shown.floor_char_boundary(TOLD_MAX));
            (format!("{said}:"), Some(shown))
        }
    }
}

pub(super) async fn give(given: Given, cx: &Cx) -> Result<String, String> {
    let child = crew::known(&given.id, cx)?;
    let what = meant(given.what)?;
    match &what {
        What::Stop => return super::stop(&given.id, cx).await,
        What::Set { values } => may_set(values, cx.gate.mode()),
        What::End => ends(&child, cx),
        _ => Ok(()),
    }?;
    let order = OrderId::fresh();
    let mut coming = cx.team.command(&child, &order, &what)?;
    let said = format!("{} at {}", called(&what), crew::letter(&child, cx));
    match tokio::time::timeout(SOON, coming.shown()).await {
        Ok(done) => {
            let (line, shown) = told(&said, done);
            Ok(shown.map_or_else(|| line.clone(), |shown| format!("{line}\n{shown}")))
        }
        Err(_) => comes_later(said, format!("{KEY}{}", order.0), coming, cx),
    }
}

/// Nobody waits for what it was doing.
fn ends(child: &SessionId, cx: &Cx) -> Result<(), String> {
    let is_at_work = cx.journal.children_at_work().contains(child);
    let off = is_at_work.then(|| team::call_off(&cx.journal, child, ""));
    off.unwrap_or(Ok(())).map_err(|error| error.to_string())
}

fn comes_later(said: String, key: String, mut coming: Coming, cx: &Cx) -> Result<String, String> {
    let open = tell(&key, json!({ "said": said }), String::new(), None);
    cx.journal.append(open).map_err(|error| error.to_string())?;
    let answer = format!("{said}: not done yet. What comes of it is told with a later request.");
    let journal = std::sync::Arc::clone(&cx.journal);
    tokio::spawn(async move {
        let (line, shown) = told(&said, coming.shown().await);
        if let Err(error) = journal.append(tell(&key, json!(true), line, shown)) {
            tracing::warn!(%error, "what came of a command at a child is lost");
        }
    });
    Ok(answer)
}

/// Close those that the worker before this one still waited for.
pub fn cut_short(journal: &Journal, events: &[&Event]) -> Result<(), LogError> {
    let mut open: BTreeMap<&str, &str> = BTreeMap::new();
    for event in events {
        if let Body::Told { key, value, .. } = &event.body
            && key.starts_with(KEY)
        {
            open.remove(key.as_str());
            let said = value.get("said").and_then(Value::as_str);
            open.extend(said.map(|said| (key.as_str(), said)));
        }
    }
    open.into_iter().try_for_each(|(key, said)| {
        let why = "this session ended before it was done, so what came of it is not known";
        let (line, _) = told(said, Err(why.to_owned()));
        journal.append(tell(key, json!(true), line, None)).map(drop)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(what: Value) -> Result<What, String> {
        let Value::Object(what) = what else {
            panic!("an object")
        };
        meant(what)
    }

    #[test]
    fn a_command_is_none_for_the_model_and_none_that_nobody_knows() {
        for (what, why) in [
            (json!({ "do": "say", "content": [] }), "`tell`"),
            (
                json!({ "do": "answer", "ask": "a", "value": 1 }),
                "`answer`",
            ),
            (
                json!({ "do": "list", "change": { "change": "start" } }),
                "`",
            ),
            (json!({ "do": "run" }), "`run` with `command`"),
            (json!({ "do": "dance" }), "`do` is"),
        ] {
            let refused = read(what.clone()).unwrap_err();
            assert!(refused.contains(why), "{what}: {refused}");
        }
        assert_eq!(read(json!({ "do": "rewind" })), Ok(What::Rewind { to: 0 }));
        assert_eq!(read(json!({ "do": "compact" })), Ok(What::compact()));
    }

    #[test]
    fn nobody_gives_a_child_more_than_they_may_do_themselves() {
        let set = |key: &str, value: &str| BTreeMap::from([(key.to_owned(), json!(value))]);
        assert_eq!(may_set(&set(MODE, "ask"), Mode::Edits), Ok(()));
        assert_eq!(may_set(&set(MODE, "edits"), Mode::Edits), Ok(()));
        assert_eq!(may_set(&set(TIER, "T3"), Mode::Plan), Ok(()));
        assert!(may_set(&set(MODE, "bypass"), Mode::Edits).is_err());
        assert!(may_set(&set("settings", "{}"), Mode::Bypass).is_err());
    }
}
