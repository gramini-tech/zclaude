//! What an event says in plain words, for whoever cannot draw the event itself.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::session::block::{Block, Unknown, say_all};
use crate::session::event::{Author, Body, Fault, RunEnd, Touched, WakeResult};
use crate::session::list::{List, said_of};
use crate::session::reading::CHILD;

/// The words of an event that is no message of the conversation; empty where nobody needs any.
pub(super) fn say(body: &Body, list: &List) -> String {
    match body {
        Body::Opened(opened) => format!(
            "session {} on {}: {}",
            opened.id.as_str().chars().take(8).collect::<String>(),
            opened.harness,
            opened.cwd.display()
        ),
        Body::Folding { .. } | Body::Folded { .. } => folded(body).to_owned(),
        Body::Listed(listed) => {
            let item = list.get(&listed.item);
            item.and_then(|item| said_of(item, &listed.change))
                .unwrap_or_default()
        }
        Body::Noted { text, .. } => format!("noted: {text}"),
        Body::Rang { text, files } => [format!("to your phone: {text}"), say_all(files)]
            .join("\n")
            .trim_end()
            .to_owned(),
        Body::Later(later) => format!("will wake: {}", later.prompt),
        Body::Woke { result, .. } => woken(*result).to_owned(),
        Body::Set { values } => set(values),
        Body::Told {
            key, value, text, ..
        } => told(key, value, text),
        Body::Shown { asked, blocks, .. } => format!("{asked}\n{}", say_all(blocks)),
        Body::Rewound { touched, left, .. } => format!("went back{}", put_back(touched, left)),
        Body::Closed => "the session has ended".to_owned(),
        Body::Seen { .. } => "its record is not on this machine any more".to_owned(),
        Body::Other(unknown) => newer(unknown),
        _ => String::new(),
    }
}

const fn folded(body: &Body) -> &'static str {
    match body {
        Body::Folding { off: false } => "folding the conversation up",
        Body::Folding { off: true } => "nothing was folded up",
        _ => "the conversation so far was folded up",
    }
}

fn newer(unknown: &Unknown) -> String {
    let said = Block::Other(unknown.clone()).say();
    if unknown.contains_key("say") {
        return said;
    }
    let kind = unknown.get("event").and_then(Value::as_str);
    format!("({} of a newer version)", kind.unwrap_or("something"))
}

const fn woken(result: WakeResult) -> &'static str {
    match result {
        WakeResult::Nothing => "",
        WakeResult::Dropped => "woke: called off",
        WakeResult::Progress => "woke: progress",
        WakeResult::Done => "woke: done",
        WakeResult::Blocked => "woke: blocked",
        WakeResult::NeedsYou => "woke: needs you",
    }
}

fn set(values: &BTreeMap<String, Value>) -> String {
    let one = |(key, value): (&String, &Value)| {
        let value = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned);
        format!("{key} = {value}")
    };
    let all: Vec<String> = values.iter().map(one).collect();
    format!("set {}", all.join(", "))
}

fn told(key: &str, value: &Value, text: &str) -> String {
    if key.starts_with(CHILD) {
        let outcome = value.get("outcome").and_then(Value::as_str);
        return outcome.map_or_else(
            || "a member is done".to_owned(),
            |outcome| format!("a member works on: {outcome}"),
        );
    }
    if !text.is_empty() {
        return text.to_owned();
    }
    let block = serde_json::from_value::<Block>(value.clone());
    block.map_or_else(|_| String::new(), |block| block.say())
}

/// What a rewind did to files, to be put after what it is called.
pub(crate) fn put_back(touched: &[Touched], left: &[String]) -> String {
    let paths: Vec<&str> = touched.iter().map(|t| t.path.as_str()).collect();
    let back = (!paths.is_empty()).then(|| format!("; files put back: {}", paths.join(", ")));
    let stay = (!left.is_empty()).then(|| format!("\nleft as they are: {}", left.join("; ")));
    [back, stay].into_iter().flatten().collect()
}

/// Who gave an answer.
pub(super) fn answerer(by: &Author, assumed: bool) -> String {
    match by {
        _ if assumed => "assumed by the team".to_owned(),
        Author::Owner { at } if at.is_empty() => "answered".to_owned(),
        Author::Owner { at } => format!("answered in the {at}"),
        Author::Session { session } => format!("answered by session {session}"),
        Author::Peer(peer) => format!("answered by {}", peer.name),
        Author::Harness => "answered by the harness".to_owned(),
    }
}

/// How a call ended, where that has to be said.
pub(super) fn ended(how: &RunEnd) -> Option<String> {
    Some(match how {
        RunEnd::Ok => return None,
        RunEnd::Failed { exit: Some(code) } => format!("exit {code}"),
        RunEnd::Failed { exit: None } => "failed".to_owned(),
        RunEnd::Denied(why) => format!("denied: {why}"),
        RunEnd::Stopped => "stopped".to_owned(),
        RunEnd::TimedOut => "timed out".to_owned(),
        RunEnd::Unknown => "nobody knows what it did".to_owned(),
    })
}

pub(super) fn fault(fault: &Fault) -> String {
    [fault.what.as_str(), fault.next.as_str()]
        .join("\n")
        .trim_end()
        .to_owned()
}
