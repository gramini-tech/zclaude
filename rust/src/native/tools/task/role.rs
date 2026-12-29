//! What the role of a child brings along: its text, the skills that it begins with, its notes from
//! earlier sessions, and what it asks for beside.

use std::path::{Path, PathBuf};

use crate::model::effort::Effort;
use crate::model::tiers::Tier;
use crate::native::boot::roles::{Role, notes};
use crate::native::gate::mode::Mode;
use crate::native::prompt::around;
use crate::native::team::is_built_in;
use crate::native::tools::Cx;

/// As many lines of a role's notes are told.
const NOTES: usize = 200;

/// What stands above a role's text. Whoever started the child has often not read that.
const HEAD: &str = "Your role, in the user's words. Where the words above ask for something else, \
                    such as another form of answer, these hold:";

/// What the role of a child brings along.
#[derive(Default)]
pub struct Taken {
    /// What is added to its brief.
    pub text: String,
    pub tier: Option<Tier>,
    pub effort: Option<Effort>,
    pub mode: Option<Mode>,
    pub turns: Option<u64>,
    /// Where it keeps its notes.
    pub notes: Option<PathBuf>,
}

/// What the role `name` brings along; `None` for one that needs no text.
pub fn taken(name: &str, cx: &Cx) -> Result<Option<Taken>, String> {
    let Some(role) = role_named(name, cx)? else {
        return Ok(None);
    };
    let laws = cx.gate.laws();
    let read = role.read(&laws.places, laws.is_trusted);
    let (form, words) = read.map_err(|error| error.to_string())?;
    let notes = notes(name, &form, &laws.places);
    let skills = with_skills(&form.skills, cx)?;
    let known = with_notes(notes.as_deref())?;
    Ok(Some(Taken {
        text: format!("\n\n{HEAD}\n{words}{skills}{known}"),
        tier: form.tier,
        effort: form.effort,
        mode: form.mode.as_deref().and_then(Mode::of),
        turns: form.turns,
        notes,
    }))
}

/// The role of this name; `None` for one that needs no text.
fn role_named(name: &str, cx: &Cx) -> Result<Option<Role>, String> {
    let roles = cx.more.roles.get();
    if let Some(role) = roles.iter().find(|role| role.name == name) {
        return Ok(Some(role.clone()));
    }
    if is_built_in(name) {
        return Ok(None);
    }
    let names: Vec<&str> = roles.iter().map(|role| role.name.as_str()).collect();
    Err(match names.join(", ").as_str() {
        "" => format!("There is no role {name:?}, nor any other: name the `kind` of work."),
        names => format!("There is no role {name:?}. There is {names}."),
    })
}

/// The skills that a role begins with.
fn with_skills(names: &[String], cx: &Cx) -> Result<String, String> {
    let skills = cx.more.skills.get();
    let around = around(cx);
    let texts = names.iter().map(|name| {
        let skill = skills.iter().find(|skill| skill.name == *name);
        let none = || format!("Its role begins with the skill {name:?}, and there is none.");
        let text = skill.ok_or_else(none)?.text("", &around);
        let text = text.map_err(|error| error.to_string())?;
        Ok(format!("\n\n{text}"))
    });
    texts.collect()
}

/// What a role has noted in earlier sessions, and where it goes on noting.
fn with_notes(folder: Option<&Path>) -> Result<String, String> {
    let Some(folder) = folder else {
        return Ok(String::new());
    };
    let made = std::fs::create_dir_all(folder);
    made.map_err(|error| format!("{}: {error}", folder.display()))?;
    let index = std::fs::read_to_string(folder.join("MEMORY.md")).unwrap_or_default();
    let index: Vec<&str> = index.lines().take(NOTES).collect();
    let known = match index.join("\n") {
        none if none.trim().is_empty() => "Nothing is there yet.".to_owned(),
        known => format!("Its MEMORY.md so far:\n\n{known}"),
    };
    Ok(format!(
        "\n\nYour role keeps notes from one session to the next in {}, which you may write: what will help the next time, one fact a file, each with a line in MEMORY.md. {known}",
        folder.display()
    ))
}
