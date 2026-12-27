//! What a child is started with: its brief, made whole, and whether there may be one.

use serde_json::{Map, json};

use super::Child;
use crate::model::kinds::Kind;
use crate::model::tiers::Tier;
use crate::native::opinion::{claims, rules::Book};
use crate::native::team::{self, Brief, MOST, Start};
use crate::native::tools::list::named;
use crate::native::tools::{Cx, resolve};
use crate::native::wake::now_ms;
use crate::session::event::Event;
use crate::session::handoff::{last_within, numbered, said_until};
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{Added, How, List, Rank};
use crate::session::options::MODE;
use crate::session::reading::live;

/// How much of the person's words goes along with a child's brief, in bytes.
const ASKED: usize = 8_000;

/// What a child is started with, and its first words; or what is in the way.
/// `next` is the item that it takes over, as it is put on its own list.
pub fn prepared(mut child: Child, next: Option<Added>, cx: &Cx) -> Result<(Start, String), String> {
    let tier = child.may_start(cx);
    let tier = tier.and_then(|tier| may_begin(next.as_ref(), cx).map(|()| tier))?;
    let kind = child.kind_with(next.as_ref())?;
    child.with_role(kind, cx)?;
    let id = SessionId::fresh();
    let events = cx.journal.events().map_err(|error| error.to_string())?;
    let words = child.first_words(&id, &live(&events), cx)?;
    let start = Start {
        id,
        tier: tier.map(|tier| tier.to_string()),
        // It may do what this session may, as it is now.
        set: Map::from_iter([(MODE.to_owned(), json!(cx.gate.mode().word()))]),
        item: child.item(kind, next),
        brief: Brief {
            outcome: child.outcome,
            evidence: child.evidence,
            paths: child.paths,
            kind: Some(kind),
            role: child.role,
            up_to: None,
        },
    };
    Ok((start, words))
}

/// Whether something else is so urgent that nothing is started.
fn may_begin(next: Option<&Added>, cx: &Cx) -> Result<(), String> {
    let is_urgent = next.is_some_and(|next| next.rank == Rank::URGENT);
    match emergency(cx).filter(|_| !is_urgent) {
        Some(urgent) => Err(format!(
            "{urgent} is urgent: nothing else is started until it is done."
        )),
        None => Ok(()),
    }
}

impl Child {
    /// What it is told, unless another child is at work on the same files.
    fn first_words(&self, id: &SessionId, events: &[&Event], cx: &Cx) -> Result<String, String> {
        if let Some(why) = team::in_the_way(events, id, Some(&self.paths), &cx.cwd) {
            return Err(format!(
                "It was not started: {why}. Give this one other paths, or start it when that one has answered."
            ));
        }
        let limits = if self.paths.is_empty() {
            String::new()
        } else {
            asked(events)
        };
        Ok(self.words() + &limits)
    }

    /// What its work is for, as it is named or as the item that it takes over is.
    fn kind_with(&self, next: Option<&Added>) -> Result<Kind, String> {
        let kind = match self.kind.as_deref() {
            Some(word) => named(word)?,
            None => next.and_then(|next| next.kind).unwrap_or(Kind::Development),
        };
        if kind.changes_files() && self.paths.is_empty() {
            return Err(format!(
                "A child for {kind} changes files: name the `paths` that it may change."
            ));
        }
        Ok(kind)
    }

    /// Its work as the first item of its list.
    fn item(&self, kind: Kind, next: Option<Added>) -> Added {
        let next = next.unwrap_or_default();
        let check = self.check.as_deref().and_then(How::parse);
        Added {
            text: self.outcome.trim().to_owned(),
            kind: Some(kind),
            check: check.or(next.check),
            within_min: self.within.filter(|within| *within > 0).or(next.within_min),
            ..next
        }
    }

    /// Add what is written for its role to its brief.
    fn with_role(&mut self, kind: Kind, cx: &Cx) -> Result<(), String> {
        if kind == Kind::Review {
            self.read_all(cx)?;
        }
        let text = self.role.as_deref().map(|name| written_for(name, cx));
        let text = text.transpose()?;
        self.brief += &text.map_or_else(String::new, |text| format!("\n\nYour role:\n{text}"));
        Ok(())
    }

    /// The tier named for a child that this session may start as it is asked for, or what is in the way.
    fn may_start(&self, cx: &Cx) -> Result<Option<Tier>, String> {
        if cx.journal.opened().parent.is_some() {
            return Err("A child starts no children: do the work yourself.".to_owned());
        }
        let given = [
            ("outcome", &self.outcome),
            ("evidence", &self.evidence),
            ("brief", &self.brief),
        ];
        if let Some((name, _)) = given.iter().find(|(_, text)| text.trim().is_empty()) {
            return Err(format!("`{name}` is empty."));
        }
        let at_work = cx.journal.children_at_work().len();
        if at_work >= MOST {
            return Err(format!(
                "{at_work} children are at work, which is the most there may be. Do something yourself, or end your turn: you go on when they have answered."
            ));
        }
        let is_outside = |path: &&String| {
            let at = crate::native::gate::act::real(&resolve(&cx.cwd, path));
            !cx.gate.laws().fence.may_write(&at)
        };
        if let Some(path) = self.paths.iter().find(is_outside) {
            return Err(format!(
                "{path} is outside the project, so no child changes it."
            ));
        }
        match self.tier.as_deref() {
            None => Ok(None),
            Some(tier) => Tier::parse(tier)
                .map(Some)
                .ok_or_else(|| "`tier` is T1 to T5.".to_owned()),
        }
    }

    /// The brief of a reader: what was changed, what was asked, and the rules.
    fn read_all(&mut self, cx: &Cx) -> Result<(), String> {
        let book = Book::read(&cx.gate.laws().places);
        let whole = cx
            .past
            .with(cx, |work| claims::reader_brief(work, 0, &book));
        // Without a change of this session's it is of something else, which the brief names.
        if let Some(whole) = whole.map_err(|error| error.to_string())? {
            self.brief = format!("{}\n\n{whole}", self.brief.trim());
        }
        self.paths.clear();
        Ok(())
    }
}

/// What the person has asked for here, the last of it: a brief leaves out what its writer did not
/// think of, and a limit that the person set holds for whoever changes files for them.
fn asked(events: &[&Event]) -> String {
    let all = said_until(events, u64::MAX);
    let said = last_within(&all, ASKED);
    if said.is_empty() {
        return String::new();
    }
    let before = if said.len() == all.len() {
        ""
    } else {
        ", without the oldest"
    };
    format!(
        "\n\nWhat the user said to the session that started you{before}. Your work is the outcome above and nothing more of this; the limits in it hold for you too:\n\n{}",
        numbered(said)
    )
}

/// What the person has written for a role.
fn written_for(name: &str, cx: &Cx) -> Result<String, String> {
    let roles = cx.more.roles();
    if let Some(role) = roles.iter().find(|role| role.name == name) {
        return role.text().map_err(|error| error.to_string());
    }
    let names: Vec<&str> = roles.iter().map(|role| role.name.as_str()).collect();
    Err(match names.join(", ").as_str() {
        "" => format!("There is no role {name:?}, nor any other: name the `kind` of work."),
        names => format!("There is no role {name:?}. There is {names}."),
    })
}

/// What is so urgent that everything else waits.
fn emergency(cx: &Cx) -> Option<ItemId> {
    let urgent = |list: &List| Some(list.at(now_ms()).emergency()?.id.clone());
    cx.journal.list(urgent)
}
