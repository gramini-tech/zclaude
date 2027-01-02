//! An ask for those who build a form of their own: its words, and an answer's shape as a JSON schema.

use serde_json::{Map, Value, json};

use super::{Ask, Field, FieldKind, Grant, Want};

impl FieldKind {
    #[must_use]
    pub fn schema(&self) -> Value {
        match self {
            FieldKind::Number { min, max, .. } => {
                let limits = [("minimum", min), ("maximum", max)].into_iter();
                let limits = limits.filter_map(|(key, at)| Some((key.to_owned(), json!((*at)?))));
                let is = [("type".to_owned(), json!("number"))];
                Value::Object(is.into_iter().chain(limits).collect())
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
}

/// The question and what led to it, in plain words.
#[must_use]
pub fn words(ask: &Ask) -> String {
    let story = ask.story().into_iter().map(|block| block.say());
    let all: Vec<String> = [ask.title.clone()].into_iter().chain(story).collect();
    all.join("\n\n")
}

/// What [`Ask::check`] takes; `None` for an ask of a kind that is not known here.
#[must_use]
pub fn schema(ask: &Ask) -> Option<Map<String, Value>> {
    let schema = match &ask.want {
        Want::Permit { grants } => permit(grants),
        Want::Form { fields } => form(fields),
        Want::Text => json!({ "type": "string" }),
        // Answered where a terminal can be opened, never by a form.
        Want::Run(_) | Want::Other(_) => return None,
    };
    schema.as_object().cloned()
}

fn permit(grants: &[Grant]) -> Value {
    let one = |(n, grant): (usize, &Grant)| {
        json!({
            "type": "object", "title": grant.label, "description": grant.what,
            "properties": { "allow": { "const": n } }, "required": ["allow"],
        })
    };
    let refusal = json!({
        "type": "object", "title": "No",
        "properties": { "deny": { "type": "string" } }, "required": ["deny"],
    });
    let all: Vec<Value> = (grants.iter().enumerate().map(one))
        .chain([refusal])
        .collect();
    json!({ "oneOf": all })
}

fn form(fields: &[Field]) -> Value {
    let one = |field: &Field| {
        let mut schema = field.is.schema();
        if matches!(field.is, FieldKind::Choice { free: true, .. }) {
            schema = json!({ "anyOf": [schema, { "type": "string" }] });
        }
        if let Some(schema) = schema.as_object_mut() {
            schema.insert("title".to_owned(), json!(field.label));
            if !field.help.is_empty() {
                schema.insert("description".to_owned(), json!(field.help));
            }
        }
        (field.key.clone(), schema)
    };
    let required = fields.iter().filter(|field| field.required);
    json!({
        "type": "object",
        "properties": fields.iter().map(one).collect::<Map<_, _>>(),
        "required": required.map(|field| &field.key).collect::<Vec<_>>(),
    })
}
