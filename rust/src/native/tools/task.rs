//! `task`: children, for work that is independent of this session's own. One is started with what
//! it is to bring about and how that will be shown, and its answer arrives by itself.

use std::fmt::Write as _;
use std::path::Path;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Cx, Done, Tool, Touch, resolve};
use crate::model::roles::Role;
use crate::model::tiers::Tier;
use crate::native::gate::act::Act;
use crate::native::opinion::{claims, rules::Book};
use crate::native::team::{self, Brief, MOST, READER, Start};
use crate::session::block::Block;
use crate::session::event::{Author, Body};
use crate::session::ids::SessionId;
use crate::session::options::MODE;
use crate::session::reading::OUTCOME;

pub struct Task;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Input {
    Start(Child),
    Tell { id: String, text: String },
    Answer { question: String, text: String },
    Stop { id: String },
}

#[derive(Debug, Deserialize)]
struct Child {
    outcome: String,
    evidence: String,
    brief: String,
    tier: String,
    paths: Vec<String>,
    role: Option<String>,
}

impl Child {
    /// What it is told first, in the lines that a guard of the person's may look for.
    fn words(&self) -> String {
        format!(
            "{OUTCOME}{}\nEvidence: {}\n\n{}",
            self.outcome.trim(),
            self.evidence.trim(),
            self.brief.trim()
        )
    }
}

impl Tool for Task {
    fn name(&self) -> &'static str {
        "task"
    }

    fn about(&self) -> &'static str {
        "Give independent work to a child, a session of its own in the same folder. `start` it with the `outcome` you want to be true, the `evidence` that shows it, a `brief` with all it has to know (it sees nothing of this conversation), a `tier` (T4 for grunt work, T3 for bounded judgement, T2 for work like your own) and the `paths` it may change, none for one that only looks. Its answer comes to you by itself: go on with your own work, and end your turn when there is none. Give two children no path in common. `role` says what kind of work it is, which also chooses its account: `coding`, `researcher` (what a child without paths is), `documentation`, one of your named roles, or `reader`, which judges what this session has changed against the rules. When one asks something, its question comes to you: `answer` it if you can. `tell` says something to one, `stop` ends its work."
    }

    fn input(&self) -> Value {
        let text = json!({ "type": "string" });
        json!({
            "type": "object",
            "properties": {
                "start": {
                    "type": "object",
                    "properties": {
                        "outcome": text, "evidence": text, "brief": text,
                        "tier": { "enum": ["T1", "T2", "T3", "T4", "T5"] },
                        "paths": { "type": "array", "items": text },
                        "role": text
                    },
                    "required": ["outcome", "evidence", "brief", "tier", "paths"]
                },
                "tell": { "type": "object", "properties": { "id": text, "text": text }, "required": ["id", "text"] },
                "answer": { "type": "object", "properties": { "question": text, "text": text }, "required": ["question", "text"] },
                "stop": { "type": "object", "properties": { "id": text }, "required": ["id"] }
            }
        })
    }

    fn touch(&self, _: &Value) -> Touch {
        Touch::Write
    }

    fn acts(&self, input: &Value, _: &Path) -> Vec<Act> {
        let Ok(Input::Start(child)) = serde_json::from_value(input.clone()) else {
            return vec![];
        };
        let tier = Tier::parse(&child.tier);
        // The lowest has no word of its own there.
        let family = tier
            .and_then(Tier::claude_family)
            .or(Tier::T4.claude_family());
        let given = json!({
            "description": child.outcome,
            "prompt": child.words(),
            "subagent_type": child.role.as_deref().unwrap_or("general-purpose"),
            "model": family,
        });
        vec![Act::harmless("Agent", given)]
    }

    fn run(&self, input: &Value, cx: &Cx) -> Done {
        let done = match serde_json::from_value(input.clone()) {
            Ok(Input::Start(child)) => start(child, cx),
            Ok(Input::Tell { id, text }) => tell(&id, &text, cx),
            Ok(Input::Answer { question, text }) => answer(&question, &text, cx),
            Ok(Input::Stop { id }) => stop(&id, cx),
            Err(error) => Err(format!("Give `start`, `tell`, `answer` or `stop`: {error}")),
        };
        done.map_or_else(Done::failed, |said| Done::ok(vec![Block::text(said)]))
    }
}

fn start(mut child: Child, cx: &Cx) -> Result<String, String> {
    let me = cx.journal.opened();
    if me.parent.is_some() {
        return Err("A child starts no children: do the work yourself.".to_owned());
    }
    for (name, text) in [
        ("outcome", &child.outcome),
        ("evidence", &child.evidence),
        ("brief", &child.brief),
    ] {
        if text.trim().is_empty() {
            return Err(format!("`{name}` is empty."));
        }
    }
    let tier = Tier::parse(&child.tier).ok_or("`tier` is T1 to T5.")?;
    let at_work = cx.journal.children_at_work().len();
    if at_work >= MOST {
        return Err(format!(
            "{at_work} children are at work, which is the most there may be. Do something yourself, or end your turn: you go on when they have answered."
        ));
    }
    match child.role.as_deref() {
        None => {}
        Some(READER) => read_all(&mut child, cx)?,
        Some(name) => {
            if let Some(text) = role(name, cx)? {
                let _ = write!(child.brief, "\n\nYour role:\n{text}");
            }
        }
    }
    for path in &child.paths {
        let at = crate::native::gate::act::real(&resolve(&cx.cwd, path));
        if !cx.gate.laws().fence.may_write(&at) {
            return Err(format!(
                "{path} is outside the project, so no child changes it."
            ));
        }
    }
    let words = child.words();
    let start = Start {
        id: SessionId::fresh(),
        tier: tier.to_string(),
        // It may do what this session may, as it is now.
        set: Map::from_iter([(MODE.to_owned(), json!(cx.gate.mode().word()))]),
        brief: Brief {
            outcome: child.outcome,
            evidence: child.evidence,
            paths: child.paths,
            role: child.role,
        },
    };
    // First here: an answer finds somebody who waits for it.
    let value = json!({ "outcome": start.brief.outcome, "role": start.brief.role });
    let told = crate::native::facts::tell(&team::key(&start.id), value, String::new(), None);
    cx.journal.append(told).map_err(|error| error.to_string())?;
    let runtime = tokio::runtime::Handle::current();
    if let Err(why) = runtime.block_on(cx.team.start(&me.id, &start, &words)) {
        let _ = team::call_off(&cx.journal, &start.id, "");
        return Err(format!("The child was not started: {why}."));
    }
    Ok(format!("The child {} is at work.", start.id))
}

/// What is written for a role; `None` for a kind of work, which says no more than its name.
fn role(name: &str, cx: &Cx) -> Result<Option<String>, String> {
    let roles = cx.more.roles();
    if let Some(role) = roles.iter().find(|role| role.name == name) {
        return role.text().map(Some).map_err(|error| error.to_string());
    }
    let kinds = Role::ALL.into_iter().filter(|role| !role.runs_sessions());
    let kinds: Vec<&str> = kinds.map(Role::as_str).collect();
    if kinds.contains(&name) {
        return Ok(None);
    }
    let names: Vec<&str> = roles.iter().map(|role| role.name.as_str()).collect();
    Err(format!(
        "There is no role {name:?}. There is {}.",
        [&[READER], kinds.as_slice(), names.as_slice()]
            .concat()
            .join(", ")
    ))
}

/// The brief of a reader: what was changed, what was asked, and the rules.
fn read_all(child: &mut Child, cx: &Cx) -> Result<(), String> {
    let book = Book::read(&cx.gate.laws().places);
    let whole = cx
        .past
        .with(cx, |work| claims::reader_brief(work, 0, &book));
    let whole = whole.map_err(|error| error.to_string())?;
    let whole = whole.ok_or("Nothing was changed, so there is nothing to judge.")?;
    child.brief = format!("{}\n\n{whole}", child.brief.trim());
    child.paths.clear();
    Ok(())
}

fn known(id: &str, cx: &Cx) -> Result<SessionId, String> {
    let id = SessionId::from(id.trim());
    if cx.journal.has_child(&id) {
        Ok(id)
    } else {
        Err(format!("This session has no child {id}."))
    }
}

fn tell(id: &str, text: &str, cx: &Cx) -> Result<String, String> {
    let id = known(id, cx)?;
    lead(&id, text, cx, |me| cx.team.say(me, &id, text))
        .map_err(|why| format!("It was not told: {why}."))?;
    Ok(format!("{id} is told, and answers when it is done."))
}

/// Answer a question of a child, by the name it was passed on under: one may have asked several.
fn answer(question: &str, text: &str, cx: &Cx) -> Result<String, String> {
    let question = question.trim();
    let events = cx.journal.events().map_err(|error| error.to_string())?;
    let asked = events.iter().find_map(|event| match &event.body {
        Body::Said { id, by, .. } if id.as_str() == question => {
            let Author::Session { session } = by else {
                return None;
            };
            Some((session.clone(), id.question_of(session)?))
        }
        _ => None,
    });
    let (id, asked) = asked.ok_or_else(|| format!("No child has asked you {question}."))?;
    lead(&id, text, cx, |me| cx.team.answer(me, &id, &asked, text))
        .map_err(|why| format!("It was not answered: {why}."))?;
    Ok(format!("{id} has your answer and goes on."))
}

/// Send `words` to a child, which is at work from then on.
fn lead<'a, F>(
    id: &SessionId,
    words: &str,
    cx: &'a Cx,
    order: impl FnOnce(&'a SessionId) -> F,
) -> Result<(), String>
where
    F: Future<Output = Result<(), String>>,
{
    let was_at_work = cx.journal.children_at_work().contains(id);
    if !was_at_work {
        let outcome: String = words.trim().chars().take(200).collect();
        let value = json!({ "outcome": outcome });
        let told = crate::native::facts::tell(&team::key(id), value, String::new(), None);
        cx.journal.append(told).map_err(|error| error.to_string())?;
    }
    let sent = tokio::runtime::Handle::current().block_on(order(&cx.journal.opened().id));
    if sent.is_err() && !was_at_work {
        let _ = team::call_off(&cx.journal, id, "");
    }
    sent
}

fn stop(id: &str, cx: &Cx) -> Result<String, String> {
    let id = known(id, cx)?;
    if !cx.journal.children_at_work().contains(&id) {
        return Ok(format!("{id} is not at work."));
    }
    team::call_off(&cx.journal, &id, "").map_err(|error| error.to_string())?;
    let me = &cx.journal.opened().id;
    let stopped = tokio::runtime::Handle::current().block_on(cx.team.stop(me, &id));
    stopped
        .map_err(|why| format!("Nobody waits for it any more, but it was not stopped: {why}."))?;
    Ok(format!("{id} is stopped. What it changed stays."))
}
