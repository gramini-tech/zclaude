//! What a session wants the person to know wherever they are, and where that belongs in the chat
//! between the two.

use serde::{Deserialize, Serialize};

use super::block::{Block, Unknown};
use super::ids::{ItemId, PileId, PostId};
use crate::model::kinds::Kind;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Word {
    pub text: String,
    /// The files that go with it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Block>,
    #[serde(skip_serializing_if = "Answers::is_to_none")]
    pub answers: Answers,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<Quote>,
    /// It takes the place of the last one with this name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// Something to look through. Sessions of before called every one a plan.
    #[serde(alias = "plan", skip_serializing_if = "Option::is_none")]
    pub paper: Option<Draft>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub became: Vec<Became>,
}

/// Which of the person's messages it is the answer to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answers {
    #[default]
    None,
    /// All that its agent has read.
    Read,
    /// These, which it has not read yet: they were answered beside its work, and it goes on to do
    /// what they want.
    These(Vec<ItemId>),
}

impl Answers {
    const fn is_to_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

/// What a paper is, for the person who looks through it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaperKind {
    /// What is to be done: it waits for a yes.
    #[default]
    Plan,
    /// What was found out.
    Report,
    /// How something works.
    Document,
    /// It is read for itself.
    Text,
}

impl From<Kind> for PaperKind {
    /// What work of this kind is put on paper as.
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Research
            | Kind::Exploration
            | Kind::Analysis
            | Kind::Review
            | Kind::Benchmarking => Self::Report,
            Kind::Documentation => Self::Document,
            Kind::Marketing | Kind::Writing => Self::Text,
            _ => Self::Plan,
        }
    }
}

/// A paper that the person is to look at and speak their mind on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    #[serde(default)]
    pub kind: PaperKind,
    pub title: String,
    pub path: String,
    /// What is in it now.
    pub pile: PileId,
}

/// What became of something that the person said of a draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Became {
    /// The comment, or as much of its id as tells it from the others.
    pub comment: String,
    pub how: How,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    Done,
    /// It was left as it is, and why.
    Not(String),
}

/// A passage that is spoken of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub of: Source,
    /// The first and the last line, where it has lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<(u32, u32)>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum Source {
    /// Of a message, in this conversation or another.
    Post {
        post: PostId,
    },
    /// Of something that the person looks through: what they say of it goes to its agent when they
    /// are done, all at once.
    Draft {
        post: PostId,
    },
    File {
        path: String,
    },
    Diff {
        path: String,
    },
    Output {
        name: String,
    },
    #[serde(untagged)]
    Other(Unknown),
}

impl Word {
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    /// Whether it is told as something new. A card changes in its place.
    #[must_use]
    pub const fn is_news(&self) -> bool {
        self.card.is_none() && (!self.text.is_empty() || self.paper.is_some())
    }

    /// What it is about, for one line.
    #[must_use]
    pub fn headline(&self) -> &str {
        let title = self.paper.as_ref().map(|paper| paper.title.as_str());
        title.filter(|_| self.text.is_empty()).unwrap_or(&self.text)
    }

    /// Its words, and the files by their names.
    #[must_use]
    pub fn content(&self) -> Vec<Block> {
        let text = Some(&self.text).filter(|text| !text.is_empty());
        let text = text.map(Block::text).into_iter();
        text.chain(self.files.iter().cloned()).collect()
    }

    /// All of it in words.
    #[must_use]
    pub fn say(&self) -> String {
        let files = self.files.iter().map(Block::say);
        let all: Vec<String> = [self.words()].into_iter().chain(files).collect();
        all.join("\n").trim().to_owned()
    }

    /// The same without its files.
    #[must_use]
    pub fn words(&self) -> String {
        let text = Some(self.text.clone()).filter(|text| !text.is_empty());
        let paper = self.paper.iter().map(|draft| {
            let Draft { title, path, .. } = draft;
            format!("to look through: {title} ({path})")
        });
        let became = self.became.iter().map(|one| match &one.how {
            How::Done => format!("{}: done", one.comment),
            How::Not(why) => format!("{}: left, {why}", one.comment),
        });
        let all: Vec<String> = text.into_iter().chain(paper).chain(became).collect();
        all.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_plain_word_is_its_text_and_a_card_is_no_news() {
        let plain = Word::new("The import is through.");
        assert_eq!(json!(plain), json!({ "text": "The import is through." }));
        assert!(plain.is_news());
        let card = Word {
            card: Some("bench".to_owned()),
            ..plain
        };
        assert!(!card.is_news());
        let became = Became {
            comment: "ab12cd".to_owned(),
            how: How::Not("it has one caller".to_owned()),
        };
        let quiet = Word {
            became: vec![became],
            ..Word::default()
        };
        assert!(!quiet.is_news());
        assert_eq!(quiet.say(), "ab12cd: left, it has one caller");
    }
}
