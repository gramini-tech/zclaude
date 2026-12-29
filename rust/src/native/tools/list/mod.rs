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
use crate::model::effort::Effort;
use crate::model::kinds::Kind;
use crate::native::facts::{self, list::SHOWN};
use crate::native::gate::act::Act;
use crate::native::guide::Guide;
use crate::native::opinion::Work;
use crate::native::wake::now_ms;
use crate::session::block::Block;
use crate::session::ids::ItemId;
use crate::session::list::{How, Item, List as Items, Rank, Stage};
use crate::session::log::LogError;

mod add;
mod again;
mod change;
mod done;
pub mod evidence;
mod hold;
mod input;
mod meant;
pub mod more;
mod place;
pub mod product;
pub mod prose;
mod quote;
pub mod ran;
mod settled;

pub use quote::said_after;

/// What came of one change: a line for the answer, or why it was refused.
type Said = Result<String, String>;

/// Before the line of what is to be done now.
const NEXT: &str = "Next: ";

/// How long the check of an item may take.
pub const LIMIT: Duration = Duration::from_mins(15);

const FULL: &str = "What is to be done, in order. Before you begin, `add` every point of a request with `words`, the user's own that it answers, and `check`: a command that succeeds once it is done, else `answer`, `look`, `reader` or `user`. A check compares with something other than your own expectation and tries a case that the request does not give. `rank` is 0, which stops everything else, to 9; else 5. `needs` come first, `found` brought it up, `within` is its minutes, `effort` (low to xhigh) how hard a child thinks: low where there is one way, high where nobody would see a mistake. Your first change begins an item and its passing check verifies it: say neither. `done` is for the rest, with the command or output (#12) that showed it as `evidence`. `start` picks another than the next. `set` its `status`, beside calls you make anyway: what is done and next; what is in the way (`hold`); why you cannot (`fail`) or nobody needs it (`cancel`, in the user's words if any); whose it is now (`to`): `a`, or `lead`; once, that it is bigger than thought (`more`, naming the file or output that shows it, and what is left). `verify` a child's `a/i1` once you have looked. `{}` shows all.";

/// For a strong model: it keeps what it is at in mind, and a list of that costs it replies.
const LIGHT: &str = "What is given to others, waits or outlives this turn, in order. What you do yourself in this turn needs no item. `check` is a command that succeeds once it is done, else `answer`, `look`, `reader` or `user`; it is run for you. `rank` is 0, which stops everything else, to 9; `within` its minutes, `effort` (low to xhigh) how hard a child thinks. `done` takes the output (#12) that shows it as `evidence`. `set` what is in the way (`hold`), why it cannot be done (`fail`) or nobody needs it (`cancel`), and whose it is now (`to`): `a`, or `lead`. `verify` a child's `a/i1` once you have looked. `{}` shows all.";

pub struct List;

impl Tool for List {
    fn name(&self) -> &'static str {
        "list"
    }

    fn about(&self) -> &'static str {
        FULL
    }

    fn about_for(&self, guide: Guide) -> &'static str {
        if guide.is_light() { LIGHT } else { FULL }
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
        acts.extend(checks.filter_map(|how| Some(Act::check(how.command()?))));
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
    let input = product::framed(input, cx);
    let (new, steps) = product::of_open(input, cx).steps();
    let mut said = add::all(new, cx).await;
    let steps = stream::iter(steps).then(|step| taken(step, cx));
    said.extend(steps.collect::<Vec<Said>>().await);
    let is_refused = said.iter().any(Result::is_err);
    let lines = said.into_iter().map(|one| one.unwrap_or_else(|why| why));
    let mut lines: Vec<String> = lines.collect();
    let next = cx.journal.list(next);
    // What was changed last may be what comes next: its line stands there already.
    let is_said = |line: &String| next.strip_prefix(NEXT).is_some_and(|next| line == next);
    if !lines.iter().any(is_said) {
        lines.push(next);
    }
    match shown(cx, before) {
        Err(error) => Done::failed(error.to_string()),
        Ok(()) if is_refused => Done::failed(lines.join("\n")),
        Ok(()) => Done::ok(vec![Block::text(lines.join("\n"))]),
    }
}

async fn taken(step: Step, cx: &Cx) -> Said {
    match step {
        Step::Set(set) => change::set(*set, cx).await,
        Step::Start(item) => change::start(&item, cx).await,
        Step::Verify(verdict) => again::verify(verdict, cx).await,
        Step::Done(claim) => again::done(claim, cx).await,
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
        return format!("{NEXT}{}", moment.line(item));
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

/// How hard to think, by the word that a model gives.
pub fn effort_of(word: Option<&str>) -> Result<Option<Effort>, String> {
    let one = |word| {
        let words = Effort::ALL.map(Effort::as_str).join(", ");
        Effort::parse(word).ok_or_else(|| format!("`effort` is one of {words}."))
    };
    word.map(one).transpose()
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
        let by_text = || list.items().iter().rev().find(|item| item.text() == name);
        let found = list.get(&name.into()).or_else(by_text);
        found.or_else(part).cloned().ok_or_else(|| {
            let open = list.at(now_ms()).open_lines();
            format!("There is no item {name:?}. Open: {}", open.join("; "))
        })
    })
}

#[cfg(test)]
mod tests;
