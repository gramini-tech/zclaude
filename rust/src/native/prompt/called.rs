//! What a prompt calls up by its name: skills and commands, and what a server has ready.

use crate::native::boot::skills::Skill;
use crate::native::opinion::playbook;
use crate::native::tools::{Cx, more};
use crate::session::block::say_all;

/// A skill's text as it begins: its first phase, or all of one that has none.
pub async fn begun(skill: &Skill, arguments: &str, cx: &Cx) -> Result<String, String> {
    let whole = || skill.text(arguments).map_err(|error| error.to_string());
    let opened = playbook::open(skill, Some(arguments), cx).await;
    opened.unwrap_or_else(whole)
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
        && let Some(skill) = skills.iter().find(|s| s.name == name)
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
        told.push(asked_for(skill, rest, cx).await);
    }
    told
}

/// A skill that a prompt names.
async fn asked_for(skill: &Skill, arguments: &str, cx: &Cx) -> String {
    match begun(skill, arguments, cx).await {
        Ok(text) => format!("The user has asked for this skill; follow it.\n\n{text}"),
        Err(why) => format!("The skill {} cannot be used: {why}", skill.name),
    }
}

/// What a server has ready for a prompt that calls it up.
async fn prepared(text: &str, cx: &Cx) -> Option<String> {
    let (name, rest) = command(text)?;
    Some(match more::prompt(name, rest, cx).await? {
        Ok(said) => format!(
            "The user has called this up; do what it says.\n\n{}",
            say_all(&said)
        ),
        Err(why) => format!("{name} cannot be used: {why}"),
    })
}
