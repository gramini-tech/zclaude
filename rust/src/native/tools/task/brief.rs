//! What a child is started with: its brief, made whole, and whether there may be one.

use serde_json::{Map, json};

use super::Child;
use crate::model::roles::Role;
use crate::model::tiers::Tier;
use crate::native::opinion::{claims, rules::Book};
use crate::native::team::{self, MOST, READER, Start};
use crate::native::tools::{Cx, resolve};
use crate::session::event::Event;
use crate::session::handoff::{last_within, numbered, said_until};
use crate::session::ids::SessionId;
use crate::session::options::MODE;
use crate::session::reading::live;

/// How much of the person's words goes along with a child's brief, in bytes.
const ASKED: usize = 8_000;

/// What a child is started with, and its first words; or what is in the way.
pub fn prepared(mut child: Child, cx: &Cx) -> Result<(Start, String), String> {
    let tier = child.may_start(cx)?;
    child.with_role(cx)?;
    let id = SessionId::fresh();
    let events = cx.journal.events().map_err(|error| error.to_string())?;
    let events = live(&events);
    let in_the_way = team::in_the_way(&events, &id, Some(&child.paths), &cx.cwd);
    in_the_way.map_or(Ok(()), |why| {
        Err(format!(
            "It was not started: {why}. Give this one other paths, or start it when that one has answered."
        ))
    })?;
    let limits = (!child.paths.is_empty()).then(|| asked(&events));
    let words = [child.words(), limits.unwrap_or_default()].concat();
    let start = Start {
        id,
        tier: tier.map(|tier| tier.to_string()),
        // It may do what this session may, as it is now.
        set: Map::from_iter([(MODE.to_owned(), json!(cx.gate.mode().word()))]),
        brief: child.into(),
    };
    Ok((start, words))
}

impl Child {
    /// Add what is written for its role to its brief.
    fn with_role(&mut self, cx: &Cx) -> Result<(), String> {
        let is_reader = self.role.as_deref() == Some(READER);
        is_reader.then(|| self.read_all(cx)).transpose()?;
        let text = self.role.as_deref().map(|name| written_for(name, cx));
        let text = text.transpose()?.flatten();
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
        let whole = whole.map_err(|error| error.to_string())?;
        let whole = whole.ok_or("Nothing was changed, so there is nothing to judge.")?;
        self.brief = format!("{}\n\n{whole}", self.brief.trim());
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

/// What is written for a role; `None` for a kind of work, which says no more than its name.
fn written_for(name: &str, cx: &Cx) -> Result<Option<String>, String> {
    let roles = cx.more.roles();
    if let Some(role) = roles.iter().find(|role| role.name == name) {
        return role.text().map(Some).map_err(|error| error.to_string());
    }
    let kinds = Role::ALL.into_iter().filter(|role| !role.runs_sessions());
    let kinds: Vec<&str> = kinds.map(Role::as_str).collect();
    if name == READER || kinds.contains(&name) {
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
