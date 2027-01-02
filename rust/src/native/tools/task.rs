//! `task`: children, for work that is independent of this session's own. One is started with what
//! it is to bring about and how that will be shown, and its answer arrives by itself.

use std::path::Path;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::list::item_of;
use super::{Cx, Done, Tool, Touch};
use crate::model::kinds::Kind;
use crate::model::tiers::Tier;
use crate::native::boot::form::Form;
use crate::native::boot::skills::{Skill, first_sentence};
use crate::native::crew;
use crate::native::gate::act::Act;
use crate::native::team::{self, Start};
use crate::session::block::Block;
use crate::session::event::{Author, Body};
use crate::session::list::{Added, Item, down};
use crate::session::reading::OUTCOME;

mod brief;
pub mod command;
mod fit;
mod role;
use brief::prepared;

/// As much is said of what a skill is for.
const ABOUT: usize = 200;

pub struct Task;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Input {
    Start(Child),
    Tell { id: String, text: String },
    Answer { question: String, text: String },
    Command(command::Given),
    Stop(String),
}

#[derive(Debug, Deserialize)]
struct Child {
    outcome: String,
    evidence: String,
    brief: String,
    tier: Option<String>,
    paths: Vec<String>,
    kind: Option<String>,
    role: Option<String>,
    check: Option<String>,
    /// The item of the list that it takes over.
    item: Option<String>,
    /// The minutes that it may take.
    within: Option<u32>,
    effort: Option<String>,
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
        "Give independent work to a child: a session of its own in this folder, called a, b, c. `start` it with the `outcome` that is to be true, the `evidence` that shows it, a `brief` (it sees nothing of this conversation), its `kind` (chooses account and model), and the `paths` it may change, if any. `item` hands over one of the list. Name a `check` if a command can tell: failing it, the child tries again, then a stronger model. A `review` judges what this session has changed. `tier` (T4 grunt to T2 hard) and `role` only if the user named one or you know better. Its answer comes by itself: go on, or end your turn. No two share a path; leave theirs alone. `answer` what one asks if you can. `command` (`id`, `do`) acts there without its model: `run` (`command`), `set` (`values`: tier, effort, mode), `compact` (`keep`, your summary), `rewind` (your last words) or `end`."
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
                        "tier": text,
                        "paths": { "type": "array", "items": text },
                        "kind": text, "role": text, "check": text, "item": text,
                        "within": { "type": "integer" }, "effort": text
                    },
                    "required": ["outcome", "evidence", "brief", "paths", "kind"]
                },
                "tell": { "type": "object", "properties": { "id": text, "text": text } },
                "answer": { "type": "object", "properties": { "question": text, "text": text } },
                "command": { "type": "object" },
                "stop": text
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
        let tier = child.tier.as_deref().and_then(Tier::parse);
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
        let check = child.check.as_deref().filter(|run| !run.trim().is_empty());
        let mut acts = vec![Act::harmless("Agent", given)];
        acts.extend(check.map(|run| Act::run(run, None)));
        acts
    }

    fn unfit(&self, input: &Value, cx: &Cx) -> Option<String> {
        let Ok(Input::Start(child)) = serde_json::from_value(input.clone()) else {
            return None;
        };
        child.fits(cx).err()
    }

    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done> {
        let done = led(input, cx);
        Box::pin(async move {
            let done = done.await;
            done.map_or_else(Done::failed, |said| Done::ok(vec![Block::text(said)]))
        })
    }
}

async fn led(input: &Value, cx: &Cx) -> Result<String, String> {
    match serde_json::from_value(input.clone()) {
        Ok(Input::Start(child)) => start(child, cx).await,
        Ok(Input::Tell { id, text }) => tell(&id, &text, cx).await,
        Ok(Input::Answer { question, text }) => answer(&question, &text, cx).await,
        Ok(Input::Command(given)) => command::give(given, cx).await,
        Ok(Input::Stop(id)) => stop(&id, cx).await,
        Err(error) => Err(format!(
            "Give `start`, `tell`, `answer`, `command` or `stop`: {error}"
        )),
    }
}

/// Have a child do what a skill says, which asks for that in its head; what to tell of it. Where no
/// child can be started the session does it itself.
pub async fn of_skill(skill: &Skill, form: &Form, text: String, cx: &Cx) -> String {
    let role = form.role.as_deref();
    let only_looks = role.is_some_and(team::is_looker) || form.only_looks();
    let (paths, kind) = if only_looks {
        (vec![], Kind::Exploration)
    } else {
        (vec![".".to_owned()], Kind::Operations)
    };
    let child = Child {
        outcome: format!("{}: {}", skill.name, first_sentence(&skill.about, ABOUT)),
        evidence: "what the skill itself asks for".to_owned(),
        brief: text.clone(),
        tier: form.tier.map(|tier| tier.to_string()),
        paths,
        kind: Some(kind.as_str().to_owned()),
        role: form.role.clone(),
        check: None,
        item: None,
        within: None,
        effort: form.effort.map(|effort| effort.to_string()),
    };
    match start(child, cx).await {
        Ok(said) => format!(
            "{said} It does what the skill {} says; its answer comes by itself.",
            skill.name
        ),
        Err(why) => format!("{text}\n\n(A child was to do this. {why} Do it yourself.)"),
    }
}

async fn start(child: Child, cx: &Cx) -> Result<String, String> {
    let places = cx.team.places(&cx.journal.opened().id).await;
    let (item, next) = taken_over(child.item.as_deref(), cx).await?.unzip();
    let prepared = cx.blocking(move |cx| prepared(child, next, cx)).await;
    let (mut start, words) = prepared?;
    let place = places.zip(start.item.kind);
    let usual =
        place.and_then(|(places, kind)| places.get(&kind).and_then(|place| place.usual_min));
    start.item.within_min = start.item.within_min.or(usual);
    let said = send(&start, &words, cx).await?;
    if let Some(item) = item {
        crew::handing::given(cx, &item, &crew::letter(&start.id, cx)).await?;
    }
    Ok(said)
}

/// The item that a new child takes over, and as it is put on the child's list, where nothing has the
/// child's own name yet.
async fn taken_over(name: Option<&str>, cx: &Cx) -> Result<Option<(Item, Added)>, String> {
    let Some(name) = name else {
        return Ok(None);
    };
    let item = item_of(cx, name)?;
    let next = crew::handing::goes_on(cx, &item).await?;
    Ok(Some((item, next.renamed(|id| down("", id)))))
}

async fn send(start: &Start, words: &str, cx: &Cx) -> Result<String, String> {
    // First here: an answer finds somebody who waits for it.
    let value = json!({
        "outcome": start.brief.outcome,
        "role": start.brief.role,
        "kind": start.brief.kind,
        "paths": start.brief.paths,
        "call": cx.call,
    });
    let told = crate::native::facts::tell(&team::key(&start.id), value, String::new(), None);
    cx.journal.append(told).map_err(|error| error.to_string())?;
    let sent = cx.team.start(start, words).await;
    match sent {
        Ok(placed) => {
            let said = format!(
                "The child {} is at work{}.",
                team::called(&crew::letter(&start.id, cx), &start.brief),
                at(&placed)
            );
            let key = crew::handing::placed_key(&start.id);
            let placed = crate::native::facts::tell(&key, placed, String::new(), None);
            cx.journal
                .append(placed)
                .map_err(|error| error.to_string())?;
            Ok(said)
        }
        Err(why) => {
            let _ = team::call_off(&cx.journal, &start.id, "");
            Err(format!("The child was not started: {why}."))
        }
    }
}

/// Where the router placed a child, and why.
fn at(placed: &Value) -> String {
    let word = |key: &str| placed.get(key).and_then(Value::as_str);
    let (Some(tier), Some(why)) = (word("tier"), word("why")) else {
        return String::new();
    };
    let up = word("up_to").map_or_else(String::new, |up| {
        format!(", and up to {up} if its check fails")
    });
    format!(" at {tier} ({why}){up}")
}

async fn tell(id: &str, text: &str, cx: &Cx) -> Result<String, String> {
    let id = crew::known(id, cx)?;
    crew::lead(&id, text, cx, cx.team.say(&id, text))
        .await
        .map_err(|why| format!("It was not told: {why}."))?;
    Ok(format!(
        "{} is told, and answers when it is done.",
        crew::letter(&id, cx)
    ))
}

/// Answer a question of a child, by the name it was passed on under: one may have asked several.
async fn answer(question: &str, text: &str, cx: &Cx) -> Result<String, String> {
    let question = question.trim();
    let events = cx
        .journal
        .history()
        .await
        .map_err(|error| error.to_string())?;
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
    crew::lead(&id, text, cx, cx.team.answer(&id, &asked, text))
        .await
        .map_err(|why| format!("It was not answered: {why}."))?;
    Ok(format!(
        "{} has your answer and goes on.",
        crew::letter(&id, cx)
    ))
}

async fn stop(id: &str, cx: &Cx) -> Result<String, String> {
    let id = crew::known(id, cx)?;
    let name = crew::letter(&id, cx);
    if !cx.journal.children_at_work().contains(&id) {
        return Ok(format!("{name} is not at work."));
    }
    team::call_off(&cx.journal, &id, "").map_err(|error| error.to_string())?;
    let stopped = cx.team.stop(&id).await;
    stopped
        .map_err(|why| format!("Nobody waits for it any more, but it was not stopped: {why}."))?;
    Ok(format!("{name} is stopped. What it changed stays."))
}
