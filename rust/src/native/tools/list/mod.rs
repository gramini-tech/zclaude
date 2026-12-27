//! `list`: what is to be done, by this session and those it leads. Items quote the person's own
//! words, are shown to be done by a command where one can tell, and are kept in order by code; the
//! model says what only it knows. One change that is refused holds up none of the others.

use std::path::Path;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::{StreamExt as _, stream};
use serde_json::{Map, Value};

use self::input::{Input, Step, schema};
use super::{Cx, Done, Tool, Touch};
use crate::model::kinds::Kind;
use crate::native::facts::{self, list::SHOWN};
use crate::native::gate::act::Act;
use crate::native::opinion::Work;
use crate::native::wake::now_ms;
use crate::session::block::Block;
use crate::session::ids::ItemId;
use crate::session::list::{How, Item, List as Items, Rank, Stage};
use crate::session::log::LogError;

mod add;
mod change;
mod done;
pub mod evidence;
mod input;
mod meant;
mod place;

/// What came of one change: a line for the answer, or why it was refused.
type Said = Result<String, String>;

/// How long the check of an item may take.
pub const LIMIT: Duration = Duration::from_mins(15);

pub struct List;

impl Tool for List {
    fn name(&self) -> &'static str {
        "list"
    }

    fn about(&self) -> &'static str {
        "What is to be done, kept in order for you. `add` every point of a request before you begin, each with `words`, the user's own that it answers, and `check`: a command that succeeds when it is done, else `answer`, `look`, `reader` or `user`. A check compares with something other than your own expectation and tries a case that the request does not give. `rank` is 0 to 9: 0 stops everything else, 5 where none is given. `needs` are items that come first, `found` the one whose work brought it up, `within` its minutes. Items begin with your first change and are verified when their check passes: say neither. `done` is for the rest, with `evidence`: the command that showed it, as you ran it, or its output (#12). `start` picks another than the next. `hold` says what is in the way, `fail` that you cannot, `cancel` that nobody needs it; one with the user's words needs theirs in `why`. Children's items are `a/i1`: `to` gives one to child `a`, or takes it back (`lead`), and you `verify` what you have looked at. `{}` shows all."
    }

    fn input(&self) -> Value {
        schema()
    }

    fn touch(&self, _: &Value) -> Touch {
        // In its place among the calls: it may be about what ran just before.
        Touch::Write
    }

    fn acts(&self, input: &Value, _: &Path) -> Vec<Act> {
        let mut acts = vec![Act::harmless("TodoWrite", input.clone())];
        // A check is run without asking again.
        let entries = ["add", "set"].iter().filter_map(|key| input.get(key));
        let entries =
            entries.flat_map(|all| all.as_array().map_or(std::slice::from_ref(all), |all| all));
        let checks = entries.filter_map(|one| How::parse(one.get("check")?.as_str()?));
        acts.extend(checks.filter_map(|how| Some(Act::run(how.command()?, None))));
        acts
    }

    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done> {
        let input = serde_json::from_value(input.clone());
        Box::pin(async move {
            match input {
                Ok(input) => listed(input, cx).await,
                Err(error) => Done::failed(format!("Nothing was listed: {error}")),
            }
        })
    }
}

async fn listed(input: Input, cx: &Cx) -> Done {
    let given = Some(input).filter(|input| *input != Input::default());
    match given {
        Some(input) => changed(input, cx).await,
        None => all(cx),
    }
}

fn all(cx: &Cx) -> Done {
    match shown(cx, 0) {
        Ok(()) => Done::ok(vec![Block::text(cx.journal.list(whole))]),
        Err(error) => Done::failed(error.to_string()),
    }
}

async fn changed(input: Input, cx: &Cx) -> Done {
    // What stands in this answer is no news before the next request.
    let before = cx.journal.list(Items::seq);
    let (new, steps) = input.steps();
    let mut said = add::all(new, cx).await;
    let steps = stream::iter(steps).then(|step| taken(step, cx));
    said.extend(steps.collect::<Vec<Said>>().await);
    let is_refused = said.iter().any(Result::is_err);
    let lines = said.into_iter().map(|one| one.unwrap_or_else(|why| why));
    let lines: Vec<String> = lines.chain([cx.journal.list(next)]).collect();
    match shown(cx, before) {
        Err(error) => Done::failed(error.to_string()),
        Ok(()) if is_refused => Done::failed(lines.join("\n")),
        Ok(()) => Done::ok(vec![Block::text(lines.join("\n"))]),
    }
}

async fn taken(step: Step, cx: &Cx) -> Said {
    match step {
        Step::Set(set) => change::set(set, cx).await,
        Step::Start(item) => change::start(&item, cx).await,
        Step::Verify(verdict) => change::verify(verdict, cx).await,
        Step::Fail(end) => change::fail(end, cx).await,
        Step::Cancel(end) => change::cancel(end, cx).await,
        Step::Done(claim) => done::done(claim, cx).await,
        Step::Limit(minutes) => change::limit(minutes, cx),
        Step::Note(note) => change::noted(note, cx),
    }
}

/// On record: the items that an answer names, which are those with news after event `since`, each
/// as of that news.
fn shown(cx: &Cx, since: u64) -> Result<(), LogError> {
    let seen: Map<String, Value> = cx.journal.list(|list| {
        let new = list.items().iter().filter(|item| item.news > since);
        new.map(|item| (item.id.0.clone(), item.news.into()))
            .collect()
    });
    if seen.is_empty() {
        return Ok(());
    }
    let told = facts::tell(SHOWN, Value::Object(seen), String::new(), None);
    cx.journal.append(told).map(|_| ())
}

fn whole(list: &Items) -> String {
    let moment = list.at(now_ms());
    let open = moment.open_lines();
    let done = list
        .items()
        .iter()
        .filter(|item| item.stage == Stage::Verified);
    let done = done.count();
    if open.is_empty() {
        return format!("Nothing is open; {done} verified.");
    }
    format!("{}\n{done} verified.", open.join("\n"))
}

/// What is to be done now, in one line.
#[must_use]
pub fn next(list: &Items) -> String {
    let moment = list.at(now_ms());
    if let Some(item) = moment.queue().first() {
        return format!("Next: {}", moment.line(item));
    }
    match moment.open_lines().first() {
        Some(line) => format!("Nothing is ready. First: {line}"),
        None => "Nothing is open.".to_owned(),
    }
}

/// How `id` stands now, in a line.
fn line_of(cx: &Cx, id: &ItemId) -> String {
    let line = |list: &Items| Some(list.at(now_ms()).line(list.get(id)?));
    cx.journal.list(line).unwrap_or_default()
}

fn rank_of(number: Option<u64>) -> Result<Option<Rank>, String> {
    let rank = number.map(|number| Rank::of(number).ok_or("`rank` is 0 to 9."));
    rank.transpose().map_err(str::to_owned)
}

/// The kind of work that a word names.
pub fn named(word: &str) -> Result<Kind, String> {
    Kind::parse(word).ok_or_else(|| {
        format!(
            "There is no kind {word:?}. There is {}.",
            Kind::words().join(", ")
        )
    })
}

/// Judge by what the session has done.
fn judged<T>(cx: &Cx, look: impl FnOnce(&Work<'_>) -> Result<T, String>) -> Result<T, String> {
    let told = cx.past.with(cx, look);
    told.unwrap_or_else(|error| Err(error.to_string()))
}

/// The item that is named by its id, by its text or by a part of that which no other has.
pub fn item_of(cx: &Cx, name: &str) -> Result<Item, String> {
    let name = name.trim();
    cx.journal.list(|list| {
        let part = || {
            let mut open = list.items().iter().filter(|item| item.is_open());
            let mut has = || open.find(|item| item.text().contains(name));
            let first = has();
            first.filter(|_| has().is_none())
        };
        let by_text = || list.items().iter().find(|item| item.text() == name);
        let found = list.get(&name.into()).or_else(by_text);
        found.or_else(part).cloned().ok_or_else(|| {
            let open = list.at(now_ms()).open_lines();
            format!("There is no item {name:?}. Open: {}", open.join("; "))
        })
    })
}

#[cfg(test)]
mod tests;
