//! A question of a session's, as the editor can show it: a permission with its buttons, a form,
//! or, where the editor has neither, words that the next prompt answers. Whatever comes back is
//! made the value that was asked for; what cannot be read as one answers nothing.

use serde_json::{Map, Value, json};

use super::updates::{content_of, markdown};
use crate::session::ask::{
    Ask, Choice, Field, FieldKind, Grant, Scope, Verdict, Want, allow, deny,
};
use crate::session::block::Block;
use crate::session::ids::SessionId;

/// Added to a field's name for an answer in one's own words.
const OWN: &str = "_own";
const DENY: &str = "deny";

/// How a question is put.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Shape {
    Permission(Value),
    Form(Value),
    /// As a message; the next prompt is the answer.
    Words(String),
}

/// `forms`: the editor has said that it shows forms.
pub(super) fn shape(ask: &Ask, session: &SessionId, forms: bool) -> Shape {
    match &ask.want {
        Want::Permit { grants } => {
            let mut options: Vec<Value> = grants
                .iter()
                .enumerate()
                .map(|(n, grant)| option(&n.to_string(), &grant.label, grant_kind(grant)))
                .collect();
            options.push(option(DENY, "Deny", "reject_once"));
            Shape::Permission(permission(ask, session, &options))
        }
        Want::Form { fields } => {
            // A secret never goes through an editor's form.
            let is_open = !fields
                .iter()
                .any(|f| matches!(f.is, FieldKind::Secret | FieldKind::Other(_)));
            if forms && is_open {
                return Shape::Form(form(ask, session, fields));
            }
            if let [field] = fields.as_slice()
                && let FieldKind::Choice {
                    options,
                    many: false,
                    free: false,
                } = &field.is
            {
                let options: Vec<Value> = options
                    .iter()
                    .map(|o| option(&o.value, &o.label, "allow_once"))
                    .collect();
                return Shape::Permission(permission(ask, session, &options));
            }
            Shape::Words(words(ask))
        }
        Want::Text if forms => {
            let field = Field {
                key: "text".to_owned(),
                label: "Your answer".to_owned(),
                is: FieldKind::Text { lines: 4 },
                required: true,
                now: None,
                help: String::new(),
            };
            Shape::Form(form(ask, session, &[field]))
        }
        Want::Text | Want::Other(_) => Shape::Words(words(ask)),
    }
}

/// The value that the editor's answer stands for; `None` where it is none.
pub(super) fn answer(ask: &Ask, result: &Value) -> Option<Value> {
    let chosen = result.pointer("/outcome/optionId").and_then(Value::as_str);
    let value = match (&ask.want, chosen) {
        (Want::Permit { .. }, Some(DENY)) => deny(""),
        (Want::Permit { .. }, Some(n)) => allow(n.parse().ok()?),
        (Want::Form { fields }, Some(option)) => json!({ fields.first()?.key.as_str(): option }),
        (want, None) if result.get("action").and_then(Value::as_str) == Some("accept") => {
            let content = result.get("content")?.as_object()?;
            match want {
                Want::Text => content.get("text")?.clone(),
                Want::Form { fields } => filled(fields, content),
                _ => return None,
            }
        }
        _ => return None,
    };
    ask.check(&value).ok().map(|()| value)
}

/// Whether the answer is a refusal, for the mark on the editor's side.
pub(super) fn is_refused(ask: &Ask, value: &Value) -> bool {
    matches!(ask.want, Want::Permit { .. }) && matches!(ask.verdict(value), Verdict::Deny(_))
}

/// What the person wrote, as the answer; the error says what was not understood.
pub(super) fn from_words(ask: &Ask, text: &str) -> Result<Value, String> {
    let text = text.trim();
    let value = match &ask.want {
        Want::Permit { grants } => {
            let labels: Vec<&str> = grants.iter().map(|g| g.label.as_str()).collect();
            let granted = nth(text, &labels);
            if granted.is_none() && text.parse::<usize>().is_ok() {
                return Err(format!("There is no {text} to choose."));
            }
            let granted = granted
                .or_else(|| is_yes(text).then_some(0))
                .filter(|n| *n < grants.len());
            // Everything that is no grant is a refusal, and tells the team why.
            granted.map_or_else(|| deny(if is_no(text) { "" } else { text }), allow)
        }
        Want::Form { fields } => {
            let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
            let mut values = Map::new();
            for field in fields {
                let written = if fields.len() == 1 {
                    Some(text)
                } else {
                    lines.next()
                };
                if let Some(written) = written {
                    values.insert(field.key.clone(), read_one(field, written)?);
                }
            }
            Value::Object(values)
        }
        Want::Text => Value::from(text),
        Want::Other(_) => {
            return Err("This version of cdeck cannot answer that question.".to_owned());
        }
    };
    ask.check(&value).map(|()| value)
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

fn read_one(field: &Field, text: &str) -> Result<Value, String> {
    let choice = |options: &[Choice], free: bool, text: &str| {
        let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
        nth(text, &labels)
            .and_then(|n| options.get(n))
            .map(|o| o.value.clone())
            .or_else(|| {
                options
                    .iter()
                    .find(|o| o.value == text)
                    .map(|o| o.value.clone())
            })
            .or_else(|| free.then(|| text.to_owned()))
            .map(Value::from)
            .ok_or_else(|| format!("“{text}” is none of the choices."))
    };
    match &field.is {
        FieldKind::Choice {
            options,
            many: false,
            free,
        } => choice(options, *free, text),
        FieldKind::Choice { options, free, .. } => text
            .split(',')
            .map(|one| choice(options, *free, one.trim()))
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

fn option(id: &str, name: &str, kind: &str) -> Value {
    json!({ "optionId": id, "name": name, "kind": kind })
}

const fn grant_kind(grant: &Grant) -> &'static str {
    match grant.scope {
        Scope::Once => "allow_once",
        Scope::Session | Scope::Project { .. } => "allow_always",
    }
}

/// The call an editor hangs a question on.
pub(super) fn call_of(ask: &Ask) -> String {
    format!("ask-{}", ask.id)
}

fn permission(ask: &Ask, session: &SessionId, options: &[Value]) -> Value {
    let mut content: Vec<Value> = ask
        .why
        .iter()
        .map(|block| content_of(block, false, &|_| None))
        .collect();
    if let Want::Permit { grants } = &ask.want
        && let Some(grant) = grants.first()
    {
        let what = Block::text(&grant.what);
        content.push(content_of(&what, true, &|_| None));
    }
    if let Want::Form { fields } = &ask.want {
        let helps = fields.iter().filter(|f| f.label != ask.title);
        content.extend(helps.map(|f| json!({ "type": "text", "text": f.label })));
    }
    let content: Vec<Value> = content
        .into_iter()
        .map(|c| json!({ "type": "content", "content": c }))
        .collect();
    json!({
        "sessionId": session,
        "toolCall": {
            "toolCallId": call_of(ask), "title": ask.title, "kind": "other",
            "status": "pending", "content": content,
        },
        "options": options,
    })
}

/// The message above a form: the question and what led to it.
fn message(ask: &Ask) -> String {
    let mut parts = vec![ask.title.clone()];
    parts.extend(ask.why.iter().map(Block::say));
    parts.join("\n\n")
}

fn form(ask: &Ask, session: &SessionId, fields: &[Field]) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for field in fields {
        let now = field.now.as_ref().or_else(|| {
            let recommended = ask.recommended.as_ref()?;
            recommended
                .get(&field.key)
                .or_else(|| recommended.is_string().then_some(recommended))
        });
        let mut schema = schema_of(&field.is);
        if let Some(schema) = schema.as_object_mut() {
            schema.insert("title".to_owned(), json!(field.label));
            if !field.help.is_empty() {
                schema.insert("description".to_owned(), json!(field.help));
            }
            if let Some(now) = now {
                schema.insert("default".to_owned(), now.clone());
            }
        }
        properties.insert(field.key.clone(), schema);
        if matches!(field.is, FieldKind::Choice { free: true, .. }) {
            properties.insert(
                format!("{}{OWN}", field.key),
                json!({ "type": "string", "title": "Or in your own words" }),
            );
        } else if field.required {
            required.push(field.key.clone());
        }
    }
    json!({
        "sessionId": session, "mode": "form", "message": message(ask),
        "requestedSchema": {
            "type": "object", "properties": properties, "required": required,
        },
    })
}

fn schema_of(is: &FieldKind) -> Value {
    match is {
        FieldKind::Number { min, max, .. } => {
            json!({ "type": "number", "minimum": min, "maximum": max })
        }
        FieldKind::Switch => json!({ "type": "boolean" }),
        FieldKind::Choice { options, many, .. } => {
            let all: Vec<Value> = options
                .iter()
                .map(|o| json!({ "const": o.value, "title": o.label, "description": o.help }))
                .collect();
            if *many {
                json!({ "type": "array", "items": { "anyOf": all } })
            } else {
                json!({ "type": "string", "oneOf": all })
            }
        }
        FieldKind::Date => json!({ "type": "string", "format": "date" }),
        _ => json!({ "type": "string" }),
    }
}

/// A filled form as our own: an answer in one's own words takes the place of a choice, or joins
/// the ones ticked.
fn filled(fields: &[Field], content: &Map<String, Value>) -> Value {
    let mut values = Map::new();
    for field in fields {
        let own = content
            .get(&format!("{}{OWN}", field.key))
            .and_then(Value::as_str)
            .filter(|own| !own.trim().is_empty());
        let is_many = matches!(field.is, FieldKind::Choice { many: true, .. });
        let chosen = content.get(&field.key).cloned();
        let value = match (own, chosen) {
            (Some(own), Some(Value::Array(mut all))) if is_many => {
                all.push(own.into());
                Some(all.into())
            }
            (Some(own), _) if is_many => Some(json!([own])),
            (Some(own), _) => Some(own.into()),
            (None, chosen) => chosen,
        };
        if let Some(value) = value.filter(|v| !v.is_null()) {
            values.insert(field.key.clone(), value);
        }
    }
    Value::Object(values)
}

/// The question as a message, for an editor that can show it in no other way.
pub(super) fn words(ask: &Ask) -> String {
    let mut out = format!("**{}**", ask.title);
    for block in &ask.why {
        out.push_str("\n\n");
        out.push_str(&markdown(block, false));
    }
    match &ask.want {
        Want::Permit { grants } => {
            for (n, grant) in (1..).zip(grants) {
                out.push_str(&line(n, &grant.label, &grant.what));
            }
            out.push_str("\n\nAnswer with a number, or say why not.");
        }
        Want::Form { fields } => {
            for field in fields {
                if field.label != ask.title {
                    out.push_str("\n\n");
                    out.push_str(&field.label);
                }
                if let FieldKind::Choice { options, .. } = &field.is {
                    for (n, choice) in (1..).zip(options) {
                        out.push_str(&line(n, &choice.label, &choice.help));
                    }
                }
            }
            out.push_str(if fields.len() > 1 {
                "\n\nYour next message is the answer, a line for each."
            } else {
                "\n\nYour next message is the answer."
            });
        }
        Want::Text => out.push_str("\n\nYour next message is the answer."),
        Want::Other(_) => out.push_str("\n\nAnswer it in `cdeck open`."),
    }
    out
}

fn line(n: usize, label: &str, help: &str) -> String {
    let help = if help.is_empty() {
        String::new()
    } else {
        format!(": {}", help.lines().next().unwrap_or_default())
    };
    format!("\n{n}. {label}{help}")
}
