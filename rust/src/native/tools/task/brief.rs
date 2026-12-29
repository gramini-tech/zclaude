//! What a child is started with: its brief, made whole, and whether there may be one.

use serde_json::{Map, Value, json};

use super::Child;
use super::role::{self, Taken};
use crate::model::kinds::Kind;
use crate::model::tiers::Tier;
use crate::native::opinion::{claims, rules::Book};
use crate::native::team::{self, Brief, MOST, Start};
use crate::native::tools::list::product::{is_settled_for, with_frame};
use crate::native::tools::list::{effort_of, named};
use crate::native::tools::{Cx, resolve};
use crate::native::wake::now_ms;
use crate::session::event::Event;
use crate::session::handoff::{last_within, numbered, said_until};
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{Added, How, List, Rank};
use crate::session::options::{EFFORT, FOLDERS, MODE, SETTINGS, TURNS, folders_in};
use crate::session::reading::live;

/// How much of the person's words goes along with a child's brief, in bytes.
const ASKED: usize = 8_000;

/// What a child is started with, and its first words; or what is in the way.
/// `next` is the item that it takes over, as it is put on its own list.
pub fn prepared(mut child: Child, next: Option<Added>, cx: &Cx) -> Result<(Start, String), String> {
    let may = child.may_start(cx);
    let kind = may.and_then(|()| child.kind_with(next.as_ref()))?;
    may_begin(next.as_ref(), kind, cx)?;
    let (role, tier) = child.with_role(kind, cx)?;
    let item = with_frame(child.item(kind, next)?, cx);
    let id = SessionId::fresh();
    let words = child.first_words(&id, cx)?;
    let start = Start {
        id,
        tier: tier.map(|tier| tier.to_string()),
        set: set_to(&item, &role, cx),
        item,
        brief: Brief {
            outcome: child.outcome,
            evidence: child.evidence,
            paths: child.paths,
            kind: Some(kind),
            role: child.role,
            notes: role.notes,
            up_to: None,
        },
    };
    Ok((start, words))
}

/// It may do what this session may, as it is now and in the same folders, or as much less as its role
/// has it, and thinks as hard as its item says.
fn set_to(item: &Added, role: &Taken, cx: &Cx) -> Map<String, Value> {
    let now = cx.gate.mode();
    let mode = role.mode.map_or(now, |mode| mode.min(now));
    let mode = (MODE.to_owned(), json!(mode.word()));
    let effort = item.effort.map(|effort| (EFFORT.to_owned(), json!(effort)));
    let turns = role.turns.map(|turns| (TURNS.to_owned(), json!(turns)));
    let folders = folders_in(&cx.gate.laws().places.added);
    let folders = folders.map(|folders| (FOLDERS.to_owned(), folders));
    let settings = lent(cx.gate.laws().places.given.as_ref());
    let settings = settings.map(|settings| (SETTINGS.to_owned(), json!(settings)));
    let set = [mode].into_iter().chain(effort);
    set.chain(turns).chain(folders).chain(settings).collect()
}

/// Of the settings that the person gave this session, those that hold for its children too: what it may
/// do and with what, but not who it is.
fn lent(given: Option<&Value>) -> Option<String> {
    let mut given = given?.as_object()?.clone();
    given.retain(|key, _| !["agent", "appendSystemPrompt"].contains(&key.as_str()));
    (!given.is_empty()).then(|| Value::Object(given).to_string())
}

/// Whether something else is so urgent that nothing is started, or product is still to settle what is
/// wanted.
fn may_begin(next: Option<&Added>, kind: Kind, cx: &Cx) -> Result<(), String> {
    let is_urgent = next.is_some_and(|next| next.rank == Rank::URGENT);
    match emergency(cx).filter(|_| !is_urgent) {
        Some(urgent) => Err(format!(
            "{urgent} is urgent: nothing else is started until it is done."
        )),
        None => is_settled_for(kind.waits_for_product(), cx),
    }
}

impl Child {
    /// What it is told, unless another child is at work on the same files.
    fn first_words(&self, id: &SessionId, cx: &Cx) -> Result<String, String> {
        let events = cx.journal.events().map_err(|error| error.to_string())?;
        let events = &live(&events);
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
        if kind.needs_paths() && self.paths.is_empty() {
            return Err(format!(
                "A child for {kind} changes files: name the `paths` that it may change."
            ));
        }
        Ok(kind)
    }

    /// Its work as the first item of its list.
    fn item(&self, kind: Kind, next: Option<Added>) -> Result<Added, String> {
        let next = next.unwrap_or_default();
        let check = self.check.as_deref().and_then(How::parse);
        let effort = effort_of(self.effort.as_deref())?;
        Ok(Added {
            text: self.outcome.trim().to_owned(),
            kind: Some(kind),
            check: check.or(next.check),
            within_min: self.within.filter(|within| *within > 0).or(next.within_min),
            effort: effort.or(next.effort).or(kind.thinks()),
            ..next
        })
    }

    /// Add what is written for its role to its brief, and take the model and the effort from there
    /// where this session names none.
    fn with_role(&mut self, kind: Kind, cx: &Cx) -> Result<(Taken, Option<Tier>), String> {
        if kind == Kind::Review {
            self.read_all(cx)?;
        }
        let name = self.role.take();
        let role = match name.as_deref() {
            Some(name) => role::taken(name, cx)?,
            None => None,
        };
        let role = role.unwrap_or_default();
        self.brief += &role.text;
        self.role = name.filter(|_| !role.text.is_empty());
        self.tier = self.tier.take().or(role.tier.map(|tier| tier.to_string()));
        let effort = role.effort.map(|effort| effort.to_string());
        self.effort = self.effort.take().or(effort);
        Ok((role, self.tier()?))
    }

    /// The tier that is named for it.
    fn tier(&self) -> Result<Option<Tier>, String> {
        let tier = self.tier.as_deref().map(|tier| {
            let read = Tier::parse(tier);
            read.ok_or_else(|| "`tier` is T1 to T5.".to_owned())
        });
        tier.transpose()
    }

    /// What is in the way of a child that this session starts as it is asked for.
    fn may_start(&self, cx: &Cx) -> Result<(), String> {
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
        Ok(())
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

/// What is so urgent that everything else waits.
fn emergency(cx: &Cx) -> Option<ItemId> {
    let urgent = |list: &List| Some(list.at(now_ms()).emergency()?.id.clone());
    cx.journal.list(urgent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::effort::Effort;

    #[test]
    fn a_child_is_held_to_what_the_person_gave_the_session_that_starts_it() {
        let given = json!({ "permissions": { "deny": ["Read(a)"] }, "agent": "x",
            "appendSystemPrompt": "Be brief.", "trustsProject": true });
        let theirs: Value = serde_json::from_str(&lent(Some(&given)).unwrap()).unwrap();
        let held = json!({ "permissions": { "deny": ["Read(a)"] }, "trustsProject": true });
        assert_eq!(theirs, held);
        assert_eq!(lent(Some(&json!({ "agent": "x" }))), None);
    }

    #[test]
    fn a_child_thinks_as_hard_as_its_kind_wants_unless_its_lead_says_how_hard() {
        let given = json!({ "outcome": "a", "evidence": "b", "brief": "c", "paths": [] });
        let quiet: Child = serde_json::from_value(given.clone()).unwrap();
        let mut named = given;
        named["effort"] = json!("low");
        let named: Child = serde_json::from_value(named).unwrap();
        let effort = |child: &Child, kind| child.item(kind, None).unwrap().effort;
        for kind in [Kind::Product, Kind::Planning, Kind::Review, Kind::Analysis] {
            assert_eq!(effort(&quiet, kind), Some(Effort::High), "{kind}");
            assert_eq!(effort(&named, kind), Some(Effort::Low), "{kind}");
        }
        assert_eq!(effort(&quiet, Kind::Development), Some(Effort::Medium));
        assert_eq!(effort(&quiet, Kind::Research), None);
        let of_item = Added {
            effort: Some(Effort::Medium),
            ..Added::default()
        };
        let next = quiet.item(Kind::Review, Some(of_item)).unwrap();
        assert_eq!(next.effort, Some(Effort::Medium), "as the item has it");
    }
}
