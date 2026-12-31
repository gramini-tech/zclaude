//! What an agent says to the person beside the talk of its turn: words, files as they are now,
//! passages, a card that changes in its place, a plan to look through. It goes into the log, and
//! from there to every device that is signed in to the deck.

use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use super::{Cx, Done, resolve};
use crate::native::gate::act::Act;
use crate::session::block::{Block, Ref};
use crate::session::event::Body;
use crate::session::pile::keep_file;
use crate::session::word::{Answers, Became, Draft, How, Quote, Source, Word};

/// How it is said that a comment was followed.
const DONE: &str = "done";

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Given {
    text: String,
    answers: bool,
    files: Vec<String>,
    quotes: Vec<Passage>,
    card: Option<String>,
    plan: Option<String>,
    became: Vec<Outcome>,
}

/// Lines of a file, from the first to the last.
#[derive(Debug, Deserialize)]
struct Passage {
    of: String,
    lines: (u32, u32),
}

#[derive(Debug, Deserialize)]
struct Outcome {
    comment: String,
    how: String,
}

impl Passage {
    fn quote(&self, cx: &Cx) -> Result<Quote, String> {
        let (from, to) = self.lines;
        let path = self.of.clone();
        let text = std::fs::read_to_string(resolve(&cx.cwd, &path));
        let text = text.map_err(|error| format!("{path} is not read ({error})."))?;
        let lines = text.lines().skip(from.saturating_sub(1) as usize);
        let lines: Vec<&str> = lines.take((to + 1).saturating_sub(from) as usize).collect();
        if lines.is_empty() {
            return Err(format!("{path} has no lines {from} to {to}."));
        }
        Ok(Quote {
            of: Source::File { path },
            lines: Some((from, to)),
            text: lines.join("\n"),
        })
    }
}

impl From<&Outcome> for Became {
    fn from(one: &Outcome) -> Self {
        let is_done = one.how.trim().eq_ignore_ascii_case(DONE);
        let how = if is_done {
            How::Done
        } else {
            How::Not(one.how.clone())
        };
        Self {
            comment: one.comment.trim_matches(['[', ']', ' ']).to_owned(),
            how,
        }
    }
}

fn name_of(path: &str) -> String {
    let name = Path::new(path).file_name();
    name.map_or_else(|| path.to_owned(), |name| name.to_string_lossy().into())
}

/// The file as it is now, kept with the session.
fn kept(path: &str, cx: &Cx) -> Result<Block, String> {
    let at = resolve(&cx.cwd, path);
    if at.is_dir() {
        return Err(format!(
            "{path} is a folder. Name its files, or pack them into one."
        ));
    }
    let kept = keep_file(&cx.piles, &at);
    let (pile, len) = kept.map_err(|error| format!("{path} is not read ({error})."))?;
    let path = at.to_string_lossy().into_owned();
    Ok(Block::File {
        file: Ref::File { path, line: None },
        pile,
        len,
    })
}

/// A document by its first heading.
fn draft(path: &str, cx: &Cx) -> Result<Draft, String> {
    let Block::File { pile, .. } = kept(path, cx)? else {
        return Err(format!("{path} is no file."));
    };
    let text = cx.piles.text(&pile);
    let text = text.map_err(|error| format!("{path} is no text ({error})."))?;
    let heading = text.lines().find_map(|line| line.strip_prefix("# "));
    Ok(Draft {
        title: heading.map_or_else(|| name_of(path), |title| title.trim().to_owned()),
        path: path.to_owned(),
        pile,
    })
}

impl Given {
    /// Only words and files.
    #[must_use]
    pub fn plain(text: String, files: Vec<String>, answers: bool) -> Self {
        Self {
            text,
            answers,
            files,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn of(input: &Value) -> Self {
        Self::deserialize(input).unwrap_or_default()
    }

    /// Everything that is read for it, and that it is sent.
    #[must_use]
    pub fn acts(&self) -> Vec<Act> {
        let quoted = self.quotes.iter().map(|passage| &passage.of);
        let read = self.files.iter().chain(&self.plan).chain(quoted);
        let reads: Vec<Act> = read.map(|path| Act::read(path)).collect();
        let sent = if reads.is_empty() {
            Act::harmless("PushNotification", json!({ "message": self.text }))
        } else {
            let sent = json!({ "files": self.files, "caption": self.text });
            Act::harmless("SendUserFile", sent)
        };
        reads.into_iter().chain([sent]).collect()
    }

    fn word(self, cx: &Cx) -> Result<Word, String> {
        let files = self.files.iter().map(|path| kept(path, cx));
        let files = files.collect::<Result<Vec<Block>, String>>()?;
        let quotes = self.quotes.iter().map(|passage| passage.quote(cx));
        let quotes = quotes.collect::<Result<Vec<Quote>, String>>()?;
        let plan = self.plan.as_deref().map(|path| draft(path, cx));
        let mut text = self.text.trim().to_owned();
        if text.is_empty() && !files.is_empty() {
            let names: Vec<String> = self.files.iter().map(|path| name_of(path)).collect();
            text = names.join(", ");
        }
        let word = Word {
            text,
            files,
            answers: if self.answers {
                Answers::Read
            } else {
                Answers::None
            },
            quotes,
            card: self.card,
            plan: plan.transpose()?,
            became: self.became.iter().map(Became::from).collect(),
        };
        let is_empty = word.content().is_empty() && word.plan.is_none() && word.became.is_empty();
        (!is_empty)
            .then_some(word)
            .ok_or_else(|| "there is nothing in it.".to_owned())
    }

    /// Say it.
    #[must_use]
    pub fn told(self, cx: &Cx) -> Done {
        let word = match self.word(cx) {
            Ok(word) => word,
            Err(why) => return Done::failed(format!("Nothing was sent: {why}")),
        };
        let has_files = !word.files.is_empty() || word.plan.is_some();
        match cx.journal.append(Body::Rang(word)) {
            Ok(_) if has_files => Done::ok(vec![Block::text(
                "Given, as it is now: they can open it on every device. Give it again after a change.",
            )]),
            Ok(_) => Done::ok(vec![Block::text(
                "It stands in their inbox, on every device.",
            )]),
            Err(error) => Done::failed(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit;
    use super::*;
    use crate::session::event::RunEnd;

    fn rang(cx: &Cx) -> Vec<Word> {
        let events = cx.journal.events().unwrap();
        let rang = events.into_iter().filter_map(|event| match event.body {
            Body::Rang(word) => Some(word),
            _ => None,
        });
        rang.collect()
    }

    fn tell(input: &Value, cx: &Cx) -> RunEnd {
        Given::of(input).told(cx).how
    }

    #[test]
    fn a_file_is_given_as_it_is_now_and_a_folder_or_nothing_is_not() {
        let (_dir, cx) = testkit::cx();
        let report = cx.cwd.join("report.html");
        std::fs::write(&report, "<h1>one</h1>").unwrap();
        let give = json!({ "files": ["report.html"], "text": " The comparison. " });
        assert_eq!(tell(&give, &cx), RunEnd::Ok);
        std::fs::write(&report, "<h1>two</h1>").unwrap();
        assert_eq!(tell(&json!({ "files": ["report.html"] }), &cx), RunEnd::Ok);
        for wrong in [json!([]), json!(["."]), json!(["report.html", "gone.html"])] {
            assert_ne!(tell(&json!({ "files": wrong }), &cx), RunEnd::Ok);
        }
        let was = |word: &Word| match word.files.as_slice() {
            [
                Block::File {
                    pile,
                    len: 12,
                    file: Ref::File { path, .. },
                },
            ] => {
                assert!(Path::new(path).is_absolute());
                (word.text.clone(), cx.piles.text(pile).unwrap())
            }
            other => panic!("{other:?}"),
        };
        let given: Vec<_> = rang(&cx).iter().map(was).collect();
        let one = |text: &str, was: &str| (text.to_owned(), was.to_owned());
        assert_eq!(
            given,
            [
                one("The comparison.", "<h1>one</h1>"),
                one("report.html", "<h1>two</h1>")
            ]
        );
        // The gate reads it like any other file: a rule that hides one holds here too.
        let acts = Given::of(&give).acts();
        assert_eq!(acts[0], Act::read("report.html"));
        assert_eq!((acts.len(), acts[1].tool.as_str()), (2, "SendUserFile"));
    }

    #[test]
    fn a_plan_goes_with_its_heading_the_passages_it_names_and_what_became_of_comments() {
        let (_dir, cx) = testkit::cx();
        let text = "intro\n# Faster start \nfirst\nsecond\n";
        std::fs::write(cx.cwd.join("start.md"), text).unwrap();
        let given = json!({
            "text": "Second version.", "plan": "start.md",
            "quotes": [{ "of": "start.md", "lines": [3, 4] }],
            "became": [
                { "comment": "[ab12cd34]", "how": "Done" },
                { "comment": "ef56ab78", "how": "it has one caller" },
            ],
        });
        assert_eq!(tell(&given, &cx), RunEnd::Ok);
        let gone = json!({ "text": "x", "quotes": [{ "of": "start.md", "lines": [9, 9] }] });
        assert_ne!(tell(&gone, &cx), RunEnd::Ok);
        let [word] = rang(&cx).try_into().unwrap();
        let plan = word.plan.unwrap();
        assert_eq!(
            (plan.title.as_str(), plan.path.as_str()),
            ("Faster start", "start.md")
        );
        assert_eq!(cx.piles.text(&plan.pile).unwrap(), text);
        assert_eq!(word.quotes[0].text, "first\nsecond");
        let became: Vec<_> = word
            .became
            .into_iter()
            .map(|b| (b.comment, b.how))
            .collect();
        let left = How::Not("it has one caller".to_owned());
        assert_eq!(
            became,
            [
                ("ab12cd34".to_owned(), How::Done),
                ("ef56ab78".to_owned(), left)
            ]
        );
        assert_eq!(Given::of(&given).acts().len(), 3);
    }
}
