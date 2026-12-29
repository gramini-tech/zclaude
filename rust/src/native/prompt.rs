//! What a prompt brings along: a skill or command it names, and the files it points at. Both are
//! told before the words of the prompt itself.

use serde_json::{Value, json};

use super::boot::instructions::imports;
use super::boot::skills::Skill;
use super::commands::untold;
use super::facts::tell;
use super::tools::{Cx, more};
use crate::session::block::{Block, say_all};
use crate::session::event::Body;
use crate::session::ids::ItemId;

mod called;
mod pointed;
mod printed;

use self::called::called_up;
pub use self::called::{around, begun};
use self::pointed::pointed_at;

/// What is pointed at is given whole up to this size, else its first part.
const FILE_MAX: usize = 16 * 1024;

/// The key under which something that `item` brought along is told.
#[must_use]
pub fn key_of(item: &ItemId) -> String {
    format!("with.{item}")
}

/// What these prompts bring along, one after the other.
pub async fn attached_to_all(all: &[(ItemId, Vec<Block>)], skills: &[Skill], cx: &Cx) -> Vec<Body> {
    let mut given = match all {
        [] => Vec::new(),
        _ => untold(cx).await,
    };
    for (item, said) in all {
        given.extend(attached(item, said, skills, cx).await);
    }
    given
}

/// The request in what was said: a wake opens with a line about itself.
fn asked_in<'a>(item: &ItemId, text: &'a str, cx: &Cx) -> &'a str {
    let is_wake = cx.journal.woken().contains_key(item);
    let after = text.split_once('\n').filter(|_| is_wake);
    after.map_or(text, |(_, prompt)| prompt)
}

/// What `said` brings along.
async fn attached(item: &ItemId, said: &[Block], skills: &[Skill], cx: &Cx) -> Vec<Body> {
    let text = say_all(said);
    let key = key_of(item);
    let mut out = Vec::new();
    let called = called_up(asked_in(item, &text, cx), skills, cx).await;
    let called = called.into_iter();
    out.extend(called.map(|told| tell(&key, json!(true), told, None)));
    for (name, words) in resources(&text, cx).await {
        let said = format!("The user points at {name}:");
        out.push(tell(&key, json!(true), said, Some(words)));
    }
    let mut names = imports(&text);
    names.dedup();
    let files = cx.blocking(move |cx| {
        let files = names.iter().filter_map(|name| pointed_at(name, cx));
        files.collect::<Vec<_>>()
    });
    let files = files.await.into_iter();
    out.extend(files.map(|(text, quoted)| tell(&key, Value::Bool(true), text, quoted)));
    out
}

/// What servers show of the things that a prompt names as `@server:uri`.
async fn resources(text: &str, cx: &Cx) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for word in text.split_whitespace() {
        let word = word.trim_end_matches(['.', ',', ';', ')', '?', '!']);
        let Some((server, uri)) = word.strip_prefix('@').and_then(|w| w.split_once(':')) else {
            continue;
        };
        if let Some(done) = more::resource(server, uri, cx).await {
            let words = say_all(&done.shown);
            let cut = words.floor_char_boundary(FILE_MAX);
            found.push((
                word.to_owned(),
                words.get(..cut).unwrap_or_default().to_owned(),
            ));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::super::tools::testkit::cx;
    use super::*;
    use crate::session::event::{Author, Later};

    #[tokio::test]
    async fn a_skill_and_the_files_named_come_along_and_nothing_else_does() {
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
            ..Skill::default()
        };
        let told = async |text: &str| -> Vec<(String, String)> {
            let said = [Block::text(text)];
            let bodies = attached(&"i".into(), &said, std::slice::from_ref(&skill), &cx).await;
            let told = bodies.into_iter().map(|body| match body {
                Body::Told { text, quoted, .. } => (text, quoted.unwrap_or_default()),
                other => panic!("{other:?}"),
            });
            told.collect()
        };
        let both = told("/do this @a.txt").await;
        assert_eq!(both.len(), 2);
        assert!(both[0].0.ends_with("Do this @a.txt well."), "{both:?}");
        assert!(both[1].1.contains("alpha"));
        let wake = [Block::text("The wake w1 has come:\n/do that")];
        let said_when_due = [
            Body::Later(Later {
                id: "w1".into(),
                due_ms: 1,
                prompt: "/do that".into(),
                check: None,
                every_ms: None,
                again: None,
            }),
            Body::Said {
                id: "w1".into(),
                by: Author::Harness,
                content: wake.to_vec(),
            },
        ];
        for body in said_when_due {
            cx.journal.append(body).unwrap();
        }
        let of_a_wake = attached(&"w1".into(), &wake, std::slice::from_ref(&skill), &cx).await;
        assert_eq!(of_a_wake.len(), 1, "what it is for is called up too");
        let twice = told("/do /do both").await;
        assert_eq!(twice.len(), 2);
        assert!(twice[0].0.ends_with("Do both well."), "{twice:?}");
        std::fs::write(cx.cwd.join("b.txt"), "one\ntwo\nthree\n").unwrap();
        let lines = told("why @b.txt#2-3?").await;
        assert!(
            lines[0].1.contains("two") && !lines[0].1.contains("one"),
            "{lines:?}"
        );
        let big = told("see @big.txt").await;
        assert!(big[0].0.contains("its first part") && big[0].1.len() <= FILE_MAX);
        assert_eq!(
            told("/usr/bin is a folder, ask @nobody or me@a.txt").await,
            vec![]
        );
    }
}
