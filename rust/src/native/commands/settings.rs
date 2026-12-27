//! `/model`, `/effort` and `/mode`: what the session is set to, and setting it.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::{At, Left, Line, reports};
use crate::session::ask::{Field, FieldKind};
use crate::session::block::Block;
use crate::session::log::LogError;
use crate::session::options::{self, Chosen, TIER};
use crate::session::order::What;
use crate::session::reading::read;

/// What there is to choose from, with a mark at what holds.
fn choices(field: &Field) -> Vec<Block> {
    let now = field.now.as_ref().and_then(Value::as_str);
    let FieldKind::Choice { options, .. } = &field.is else {
        return vec![];
    };
    let rows = options.iter().map(|one| {
        let mark = (now == Some(one.value.as_str())).then_some(" (now)");
        let name = format!("{}{}", one.value, mark.unwrap_or_default());
        (name, one.help.clone())
    });
    vec![reports::pairs(&field.label, "", rows)]
}

pub async fn set(at: &At, line: &Line, key: &'static str) -> Result<Left, LogError> {
    let fields = options::fields();
    if line.rest.is_empty() {
        let chosen = read::<Chosen>(&at.cx.journal.history().await?);
        let fields = chosen.told_in(fields);
        let field = fields.iter().find(|field| field.key == key);
        at.show(line, Ok(field.map(choices).unwrap_or_default()));
        return Ok(Left::Nothing);
    }
    let word = match key {
        // A tier is written as it is spoken of.
        TIER => line.rest.to_uppercase(),
        _ => line.rest.clone(),
    };
    let values = BTreeMap::from([(key.to_owned(), json!(word))]);
    let (text, left) = match options::check(&fields, &values) {
        Err(why) => (format!("Not set: {why}."), Left::Nothing),
        Ok(()) => (
            format!("{key} is {word} now."),
            Left::Order(Box::new(What::Set { values })),
        ),
    };
    at.say(line, text);
    Ok(left)
}
