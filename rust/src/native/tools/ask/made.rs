//! What the model gives, as an ask.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::native::tools::Cx;
use crate::session::ask::{self, Choice, Field, FieldKind, Stops, Want};
use crate::session::block::Block;

/// The one field of the form a question is.
const ANSWER: &str = "answer";

#[derive(Debug, Deserialize)]
pub(super) struct Input {
    question: String,
    #[serde(default)]
    why: String,
    #[serde(default)]
    options: Vec<Opt>,
    recommended: String,
    #[serde(default)]
    because: String,
    undoable: bool,
    #[serde(default)]
    many: bool,
    stops: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Opt {
    Label(String),
    Whole {
        label: String,
        #[serde(default)]
        help: String,
    },
}

impl From<&Opt> for Choice {
    fn from(option: &Opt) -> Self {
        let (label, help) = match option {
            Opt::Label(label) => (label, ""),
            Opt::Whole { label, help } => (label, help.as_str()),
        };
        Self {
            value: label.clone(),
            label: label.clone(),
            help: help.to_owned(),
            preview: String::new(),
        }
    }
}

/// How it is answered, and what the model would answer.
fn question(input: &Input) -> (FieldKind, Value) {
    if input.options.is_empty() {
        return (FieldKind::Text { lines: 3 }, json!(input.recommended));
    }
    let is = FieldKind::Choice {
        options: input.options.iter().map(Choice::from).collect(),
        many: input.many,
        free: true,
    };
    let one = json!(input.recommended);
    (is, if input.many { json!([one]) } else { one })
}

fn stops(input: &Input) -> Stops {
    match input.stops.as_deref().map(str::trim) {
        _ if input.undoable => Stops::Nothing,
        None | Some("") => Stops::All,
        Some(all) if all.eq_ignore_ascii_case("all") => Stops::All,
        Some(item) => Stops::Item(item.into()),
    }
}

pub(super) fn made(input: &Input, cx: &Cx) -> ask::Ask {
    let (is, recommended) = question(input);
    let title = input.question.trim().to_owned();
    let why = Some(input.why.trim()).filter(|why| !why.is_empty());
    let field = Field {
        key: ANSWER.to_owned(),
        label: title.clone(),
        is,
        required: true,
        now: None,
        help: String::new(),
    };
    let want = Want::Form {
        fields: vec![field],
    };
    ask::Ask {
        why: why.map(Block::text).into_iter().collect(),
        recommended: Some(json!({ ANSWER: recommended })),
        because: input.because.trim().to_owned(),
        undoable: input.undoable,
        stops: stops(input),
        ..ask::Ask::new(cx.journal.opened().id.clone(), title, want)
    }
}
