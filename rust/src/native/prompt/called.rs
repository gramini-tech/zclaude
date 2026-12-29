//! What a prompt calls up by its name: skills and commands, and what a server has ready.

use std::sync::Arc;

use serde_json::json;

use super::printed::with_output;
use crate::native::boot::form::Form;
use crate::native::boot::skills::Skill;
use crate::native::boot::skills::fill::Around;
use crate::native::gate::hooks::EXPANSION;
use crate::native::gate::{Kept, Laws};
use crate::native::opinion::playbook;
use crate::native::tools::task::of_skill;
use crate::native::tools::{Cx, more};
use crate::session::block::say_all;

/// The session as the text of a skill can name it.
#[must_use]
pub fn around(cx: &Cx) -> Around {
    let laws = cx.gate.laws();
    let effort = cx.lent.effort().or(laws.effort);
    Around {
        session: cx.journal.opened().id.0.clone(),
        effort: effort.map(|effort| effort.to_string()).unwrap_or_default(),
        root: laws.places.root.clone(),
        config: laws.places.config.clone(),
    }
}

/// Whether what `skill` brings along may do anything: that of a project only once the person has
/// agreed to it.
fn is_trusted(skill: &Skill, laws: &Laws) -> bool {
    laws.is_trusted || !laws.places.is_brought(&skill.path)
}

/// Open a skill, with what the person wrote after its name or, where the model goes on with it,
/// `None`. What it asks for holds from here on; its text is its first phase, or all of one that has
/// none, with the output of the commands in it.
pub async fn begun(skill: &Skill, arguments: Option<&str>, cx: &Cx) -> Result<String, String> {
    let (form, whole) = page_of(skill, arguments, cx).await?;
    lend(skill, &form, cx);
    let opened = playbook::open(skill, arguments, cx).await;
    let text = opened.unwrap_or(Ok(whole))?;
    let text = with_output(text, why_not(skill, &cx.gate.laws()), cx).await;
    Ok(if form.is_for_a_child {
        of_skill(skill, &form, text, cx).await
    } else {
        text
    })
}

/// What a skill asks for, as far as it may, and its whole text.
async fn page_of(
    skill: &Skill,
    arguments: Option<&str>,
    cx: &Cx,
) -> Result<(Form, String), String> {
    let (read, given) = (skill.clone(), arguments.unwrap_or_default().to_owned());
    let read = cx.blocking(move |cx| Ok((read.form()?, read.text(&given, &around(cx))?)));
    let read: std::io::Result<(Form, String)> = read.await;
    let (mut form, whole) = read.map_err(|error| format!("{}: {error}", skill.path.display()))?;
    if !is_trusted(skill, &cx.gate.laws()) {
        (form.tools, form.hooks) = (None, None);
    }
    Ok((form, whole))
}

/// What a skill asks for holds from here on: for the turn, and its hooks for the session.
fn lend(skill: &Skill, form: &Form, cx: &Cx) {
    cx.lent.add(form, &cx.gate.laws().places);
    if form.hooks.is_some() {
        cx.gate.keep(Kept {
            form: Arc::new(form.clone()),
            root: skill.root().to_owned(),
            notes: None,
            is_role: false,
        });
    }
}

/// Why the commands in a skill's text are not run, where they are not.
fn why_not(skill: &Skill, laws: &Laws) -> Option<&'static str> {
    if laws.skips_commands {
        Some("the settings have it off")
    } else if is_trusted(skill, laws) {
        None
    } else {
        Some("nobody has agreed yet to what this project brings along")
    }
}

/// The name that a prompt begins with, after a slash, and what follows it.
fn command(text: &str) -> Option<(&str, &str)> {
    let line = text.trim_start().strip_prefix('/')?;
    Some(line.split_once(char::is_whitespace).unwrap_or((line, "")))
}

/// More skills at the start of one prompt than this are words of it.
const CALLED_MAX: usize = 6;

/// What `text` calls up at its beginning: skills one after the other (`/one /two what to do`), or
/// what a server has ready.
pub(super) async fn called_up(text: &str, skills: &[Skill], cx: &Cx) -> Vec<String> {
    let mut called = Vec::new();
    let mut rest = text;
    while let Some((name, after)) = command(rest)
        && let Some(skill) = skills.iter().find(|s| s.name == name && !s.is_hidden)
        && called.len() < CALLED_MAX
    {
        called.push(skill);
        rest = after;
    }
    if called.is_empty() {
        return prepared(text, cx).await.into_iter().collect();
    }
    let mut told = Vec::new();
    for skill in called {
        let asked = Named {
            kind: "slash_command",
            name: &skill.name,
            rest,
            text,
        };
        told.push(match asked.refused(cx).await {
            Some(why) => why,
            None => asked_for(skill, rest, cx).await,
        });
    }
    told
}

/// What a prompt calls up, as hooks hear of it.
struct Named<'a> {
    kind: &'static str,
    name: &'a str,
    /// What was written after the name.
    rest: &'a str,
    /// All of the prompt.
    text: &'a str,
}

impl Named<'_> {
    /// What is told instead, where a hook does not let it be opened.
    async fn refused(&self, cx: &Cx) -> Option<String> {
        let about = || {
            json!({
                "expansion_type": self.kind, "command_name": self.name,
                "command_args": self.rest.trim(), "prompt": self.text,
            })
        };
        let heard = cx.gate.told(EXPANSION, self.name, about, cx).await;
        heard.denies().then(|| {
            let (name, why) = (self.name, &heard.reason);
            format!("The user has asked for /{name}, and a hook of theirs refused it: {why}")
        })
    }
}

/// A skill that a prompt names.
async fn asked_for(skill: &Skill, arguments: &str, cx: &Cx) -> String {
    match begun(skill, Some(arguments), cx).await {
        Ok(text) => format!("The user has asked for this skill; follow it.\n\n{text}"),
        Err(why) => format!("The skill {} cannot be used: {why}", skill.name),
    }
}

/// What a server has ready for a prompt that calls it up.
async fn prepared(text: &str, cx: &Cx) -> Option<String> {
    let (name, rest) = command(text)?;
    if !more::is_a_prompt(name, cx) {
        return None;
    }
    let asked = Named {
        kind: "mcp_prompt",
        name,
        rest,
        text,
    };
    if let Some(why) = asked.refused(cx).await {
        return Some(why);
    }
    Some(match more::prompt(name, rest, cx).await? {
        Ok(said) => format!(
            "The user has called this up; do what it says.\n\n{}",
            say_all(&said)
        ),
        Err(why) => format!("{name} cannot be used: {why}"),
    })
}
