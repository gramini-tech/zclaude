//! What a prompt brings along: a skill or command it names, and the files it points at. Both are
//! told before the words of the prompt itself.

use serde_json::{Value, json};

use super::boot::instructions::imports;
use super::boot::skills::Skill;
use super::facts::tell;
use super::opinion::playbook;
use super::tools::look::Look;
use super::tools::{Cx, Tool as _, resolve};
use crate::session::block::{Block, say_all};
use crate::session::event::Body;
use crate::session::ids::ItemId;

/// A file that is pointed at is given whole up to this size, else its first part.
const FILE_MAX: usize = 16 * 1024;

/// The key under which something that `item` brought along is told.
#[must_use]
pub fn key_of(item: &ItemId) -> String {
    format!("with.{item}")
}

/// What `said` brings along. Blocking.
#[must_use]
pub fn attached(item: &ItemId, said: &[Block], skills: &[Skill], cx: &Cx) -> Vec<Body> {
    let text = say_all(said);
    let mut out = Vec::new();
    if let Some(command) = text.trim_start().strip_prefix('/') {
        let (name, arguments) = command
            .split_once(char::is_whitespace)
            .unwrap_or((command, ""));
        if let Some(skill) = skills.iter().find(|s| s.name == name) {
            let whole = || skill.text(arguments).map_err(|error| error.to_string());
            let told = match playbook::open(skill, Some(arguments), cx).unwrap_or_else(whole) {
                Ok(text) => format!("The user has asked for this skill; follow it.\n\n{text}"),
                Err(why) => format!("The skill {name} cannot be used: {why}"),
            };
            out.push(tell(&key_of(item), json!(true), told, None));
        }
    }
    let mut names = imports(&text);
    names.dedup();
    for name in names {
        let path = resolve(&cx.cwd, &name);
        if !path.exists() {
            continue;
        }
        let done = Look.run(&json!({ "ops": [{ "read": { "path": name } }] }), cx);
        let is_image = done.shown.iter().any(|b| matches!(b, Block::Image { .. }));
        let (text, quoted) = if is_image {
            (format!("{name} is an image: open it with `look`."), None)
        } else {
            let content = say_all(&done.shown);
            let cut = content.floor_char_boundary(FILE_MAX);
            let head = content.get(..cut).unwrap_or_default().to_owned();
            let goes_on = if cut < content.len() {
                " (its first part; `look` gives the rest)"
            } else {
                ""
            };
            (format!("The user points at {name}{goes_on}:"), Some(head))
        };
        out.push(tell(&key_of(item), Value::Bool(true), text, quoted));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::tools::testkit::cx;
    use super::*;

    #[test]
    fn a_skill_and_the_files_named_come_along_and_nothing_else_does() {
        let (dir, cx) = cx();
        std::fs::write(cx.cwd.join("a.txt"), "alpha\n").unwrap();
        std::fs::write(cx.cwd.join("big.txt"), "line\n".repeat(8000)).unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(&path, "Do $ARGUMENTS well.").unwrap();
        let skill = Skill {
            name: "do".into(),
            about: String::new(),
            path,
            offered: false,
        };
        let told = |text: &str| -> Vec<(String, String)> {
            attached(
                &"i".into(),
                &[Block::text(text)],
                std::slice::from_ref(&skill),
                &cx,
            )
            .into_iter()
            .map(|body| match body {
                Body::Told { text, quoted, .. } => (text, quoted.unwrap_or_default()),
                other => panic!("{other:?}"),
            })
            .collect()
        };
        let both = told("/do this @a.txt");
        assert_eq!(both.len(), 2);
        assert!(both[0].0.ends_with("Do this @a.txt well."), "{both:?}");
        assert!(both[1].1.contains("alpha"));
        let big = told("see @big.txt");
        assert!(big[0].0.contains("its first part") && big[0].1.len() <= FILE_MAX);
        assert_eq!(
            told("/usr/bin is a folder, ask @nobody or me@a.txt"),
            vec![]
        );
    }
}
