//! What a main agent may do with the others of the fleet: see who is there and what each machine
//! has to spare, write to them, and start another one where the work fits.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::Links;
use super::inbox::noting::{Noted, Recalled};
use super::letters::{Carried, names_in, sessions_of};
use super::roster::{self, Machine, Session};
use super::team::Wanted;
use super::who;
use crate::model::api::{ApiError, Reply};
use crate::model::time::now_ms;
use crate::router::server::Router;
use crate::session::block::Block;
use crate::session::fleet::{Address, Letter, Why, name_of};
use crate::session::ids::{OrderId, SessionId};

/// So long the one that writes waits to hear that it has arrived.
const TAKEN: Duration = Duration::from_secs(12);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Asked {
    /// What the harness tells the agent by itself when it begins.
    Machines {},
    Who {},
    Tell(Tell),
    Start(Box<Wanted>),
    Note(Noted),
    Recall(Recalled),
}

#[derive(Debug, Deserialize)]
struct Tell {
    #[serde(default)]
    to: Value,
    #[serde(default)]
    text: String,
    #[serde(default)]
    reply: bool,
    /// As the session that writes has kept them.
    #[serde(default)]
    files: Vec<Block>,
    /// The question of a session that it started, which this answers.
    #[serde(default)]
    question: Option<String>,
    /// Leave for what the question asks, in its own words.
    #[serde(default)]
    allow: Option<String>,
}

impl Tell {
    fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty() && self.allow.is_none()
    }

    fn why(&self) -> Why {
        let question = self.question.as_deref();
        match question.map(str::trim).filter(|ask| !ask.is_empty()) {
            Some(ask) => Why::Settles {
                ask: ask.into(),
                allow: self.allow.clone(),
            },
            None => Why::Word { reply: self.reply },
        }
    }

    fn content(&self) -> Vec<Block> {
        let text = Some(self.text.trim()).filter(|text| !text.is_empty());
        let files = self.files.iter().cloned();
        text.map(Block::text).into_iter().chain(files).collect()
    }
}

/// The main agent that `name` means: its machine and the beginning of its id, or its id alone.
fn named<'a>(all: &'a [Machine], name: &str) -> Result<(&'a Machine, &'a Session), String> {
    let name = name.trim();
    let (label, id) = name
        .rsplit_once('/')
        .map_or((None, name), |(label, id)| (Some(label), id));
    let here = all.iter().filter(|machine| {
        label.is_none_or(|label| machine.id == label || machine.label.eq_ignore_ascii_case(label))
    });
    let sessions = here.flat_map(|machine| machine.is.mains().map(move |one| (machine, one)));
    let is_it =
        |(_, one): &(&Machine, &Session)| !id.is_empty() && one.opened.id.as_str().starts_with(id);
    let found: Vec<_> = sessions.filter(is_it).collect();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err(format!(
            "There is no main agent {name:?}. `who` names them, as machine/id."
        )),
        _ => Err(format!("{name:?} means several: give more of the id.")),
    }
}

fn address((machine, session): (&Machine, &Session)) -> Address {
    Address {
        machine: machine.id.clone(),
        session: session.opened.id.clone(),
        name: machine.name_of(session),
    }
}

/// Why nothing of it is written to `to`.
fn wrong(tell: &Tell, to: &[Address], own: &SessionId) -> Option<&'static str> {
    if tell.is_empty() {
        Some("There is nothing in it: give `text`.")
    } else if to.is_empty() {
        Some("Name in `to` who is to have it.")
    } else if tell.question.is_some() && to.len() > 1 {
        Some("A question is of one session: answer that one.")
    } else if tell.question.is_none() && tell.allow.is_some() {
        Some("Name in `question` what the leave is for.")
    } else if to.iter().any(|one| one.session == *own) {
        Some("That is you.")
    } else {
        None
    }
}

/// Who is to have what `own` writes.
fn readers(all: &[Machine], own: &SessionId, tell: &Tell) -> Result<Vec<Address>, String> {
    let names = names_in(&tell.to);
    let to = names.iter().map(|name| named(all, name).map(address));
    let to = to.collect::<Result<Vec<Address>, String>>()?;
    match wrong(tell, &to, own) {
        Some(why) => Err(why.to_owned()),
        None => Ok(to),
    }
}

impl Links {
    /// What the main agent of session `own` asks with its tool, answered in words.
    pub async fn asked_by(
        self: &Arc<Self>,
        router: &Arc<Router>,
        own: &SessionId,
        body: Value,
    ) -> Reply {
        let asked = Asked::deserialize(body);
        let asked = asked.map_err(|error| ApiError::invalid(error.to_string()))?;
        let said = match asked {
            Asked::Machines {} => return self.around(own).await.map(|around| json!(around)),
            Asked::Who {} => Ok(self.who(own)),
            Asked::Tell(tell) => self.writes(router, own, tell).await,
            Asked::Start(wanted) => self.starts(router, own, *wanted).await,
            Asked::Note(noted) => self.notes_down(router, own, noted).await,
            Asked::Recall(asked) => self.recalls(asked).await,
        };
        said.map(|said| json!({ "said": said }))
    }

    fn who(&self, own: &SessionId) -> String {
        let all = roster::of(&self.machines());
        let label = all.iter().find(|one| one.me).map(|one| one.label.as_str());
        let own = name_of(label.unwrap_or(super::HERE), own.as_str());
        who::told(&all, (&own, self.you().as_ref()), now_ms())
    }

    async fn writes(
        &self,
        router: &Arc<Router>,
        own: &SessionId,
        tell: Tell,
    ) -> Result<String, ApiError> {
        sessions_of(router)?.main_agent(own).await?;
        let to = readers(&roster::of(&self.machines()), own, &tell).map_err(ApiError::invalid)?;
        let id = OrderId::fresh();
        let mut said = Vec::new();
        for to in to {
            let letter = Letter {
                id: id.clone(),
                from: own.clone(),
                to,
                why: tell.why(),
                content: tell.content(),
            };
            self.keep_letter(&letter).await?;
            said.push(self.send_off(router, letter).await);
        }
        if tell.reply && tell.question.is_none() {
            said.push(
                "The answer comes to you by itself, also after your turn has ended.".to_owned(),
            );
        }
        Ok(said.join("\n"))
    }

    /// Take a letter along that lies here already, and say how far it got.
    async fn send_off(&self, router: &Router, letter: Letter) -> String {
        let name = letter.to.name.clone();
        let carried = tokio::time::timeout(TAKEN, self.carry(router, &letter)).await;
        match carried {
            Ok(Carried::There) => {
                self.is_there(letter).await;
                format!("{name} has it.")
            }
            Ok(Carried::Refused(why)) => {
                self.is_there(letter).await;
                format!("{name} does not get it: {why}.")
            }
            Ok(Carried::Waits(why)) => {
                format!("{name} does not have it yet ({why}). It is kept and goes out by itself.")
            }
            Err(_) => format!("{name} has not taken it yet. It is kept and goes out by itself."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_main_agent_is_meant_by_its_machine_and_the_beginning_of_its_id() {
        let session = |id: &str, parent: Option<&str>| {
            json!({
                "opened": { "format": 1, "version": "1", "id": id, "root": id, "parent": parent,
                    "machine": "x", "cwd": "/w", "harness": "native" },
                "now": { "state": "idle" },
            })
        };
        let all = json!({ "machines": [
            { "id": "m1", "label": "den", "is": { "teams": [session("aa11", None), session("ab22", None)] } },
            { "id": "m2", "label": "lab", "is": { "teams": [session("aa33", None), session("cc44", Some("aa33"))] } },
        ] });
        let all = roster::of(&all);
        let found = |name: &str| named(&all, name).map(|one| address(one).name);
        assert_eq!(found("den/aa"), Ok("den/aa11".to_owned()));
        assert_eq!(found("m2/aa33"), Ok("lab/aa33".to_owned()));
        assert_eq!(found("LAB/aa33"), Ok("lab/aa33".to_owned()));
        assert_eq!(found("ab"), Ok("den/ab22".to_owned()));
        for (name, why) in [
            ("aa", "means several"),
            ("den/", "no main agent"),
            ("lab", "no main agent"),
            ("cc44", "no main agent"),
        ] {
            assert!(found(name).unwrap_err().contains(why), "{name}");
        }
    }
}
