//! An answer that the person wrote as a message, where the editor had no other way to ask.

use serde_json::{Map, Value};

use super::ELSEWHERE;
use crate::session::ask::{Ask, Choice, Field, FieldKind, Grant, Want, allow, deny};

/// What the person wrote, as the answer; the error says what was not understood.
pub(in crate::acp) fn from_words(ask: &Ask, text: &str) -> Result<Value, String> {
    let text = text.trim();
    let value = match &ask.want {
        Want::Permit { grants } => granted(grants, text)?,
        Want::Form { fields } => by_lines(fields, text)?,
        Want::Text => Value::from(text),
        // An editor has no terminal for it, and can only refuse.
        Want::Run(_) if is_yes(text) => return Err(ELSEWHERE.to_owned()),
        Want::Run(_) => refused(text),
        Want::Other(_) => {
            return Err("This version of cdeck cannot answer that question.".to_owned());
        }
    };
    ask.check(&value).map(|()| value)
}

/// What `text` grants. Everything that is no grant is a refusal, and tells the team why.
fn granted(grants: &[Grant], text: &str) -> Result<Value, String> {
    let labels: Vec<&str> = grants.iter().map(|g| g.label.as_str()).collect();
    let by_yes = is_yes(text) && !grants.is_empty();
    match nth(text, &labels).or_else(|| by_yes.then_some(0)) {
        Some(n) => Ok(allow(n)),
        None if text.parse::<usize>().is_ok() => Err(format!("There is no {text} to choose.")),
        None => Ok(refused(text)),
    }
}

/// A line of `text` for each field, or all of it for the only one.
fn by_lines(fields: &[Field], text: &str) -> Result<Value, String> {
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let written: Vec<&str> = match fields {
        [_] => vec![text],
        _ => lines.collect(),
    };
    let mut values = Map::new();
    for (field, written) in fields.iter().zip(written) {
        values.insert(field.key.clone(), read_one(field, written)?);
    }
    Ok(Value::Object(values))
}

fn refused(text: &str) -> Value {
    deny(if is_no(text) { "" } else { text })
}

fn is_yes(text: &str) -> bool {
    ["y", "yes", "ok", "allow"].contains(&text.to_lowercase().as_str())
}

fn is_no(text: &str) -> bool {
    ["n", "no", "deny"].contains(&text.to_lowercase().as_str())
}

/// Which of `labels` is meant, by its number from 1 or its own words.
fn nth(text: &str, labels: &[&str]) -> Option<usize> {
    let by_number = text.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
    by_number
        .filter(|n| *n < labels.len())
        .or_else(|| labels.iter().position(|l| l.eq_ignore_ascii_case(text)))
}

/// The value of the one of `options` that is meant, by number, label or value.
fn chosen(options: &[Choice], free: bool, text: &str) -> Result<Value, String> {
    let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
    let meant = nth(text, &labels).and_then(|n| options.get(n));
    let meant = meant.or_else(|| options.iter().find(|o| o.value == text));
    let value = meant.map(|option| option.value.as_str());
    let value = value.or_else(|| free.then_some(text));
    value
        .map(Value::from)
        .ok_or_else(|| format!("“{text}” is none of the choices."))
}

fn read_one(field: &Field, text: &str) -> Result<Value, String> {
    match &field.is {
        FieldKind::Choice {
            options,
            many: false,
            free,
        } => chosen(options, *free, text),
        FieldKind::Choice { options, free, .. } => text
            .split(',')
            .map(|one| chosen(options, *free, one.trim()))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::from),
        FieldKind::Switch if is_yes(text) => Ok(true.into()),
        FieldKind::Switch if is_no(text) => Ok(false.into()),
        FieldKind::Switch => Err("Answer with yes or no.".to_owned()),
        FieldKind::Number { .. } => serde_json::from_str::<serde_json::Number>(text)
            .map(Value::from)
            .map_err(|_| format!("“{text}” is no number.")),
        FieldKind::Secret => Err(
            "That is a secret, and a secret is not written into a conversation: answer in `cdeck open`."
                .to_owned(),
        ),
        _ => Ok(text.into()),
    }
}
