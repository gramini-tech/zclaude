//! The form that a server wants filled in, as fields of a question.

use serde_json::Value;

use crate::session::ask::{Choice, Field, FieldKind};

pub fn text<'a>(of: &'a Value, key: &str) -> Option<&'a str> {
    of.get(key).and_then(Value::as_str)
}

/// The fields that a server asks for.
pub fn fields(params: &Value) -> Vec<Field> {
    let schema = params.get("requestedSchema").unwrap_or(&Value::Null);
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(key, about)| field(key, about, required.contains(&&**key)))
        .collect()
}

fn field(key: &str, about: &Value, required: bool) -> Field {
    Field {
        key: key.to_owned(),
        label: text(about, "title").unwrap_or(key).to_owned(),
        is: kind(about),
        required,
        now: about.get("default").cloned(),
        help: text(about, "description").unwrap_or_default().to_owned(),
    }
}

fn kind(about: &Value) -> FieldKind {
    let number = |key: &str| about.get(key).and_then(Value::as_f64);
    match text(about, "type") {
        Some("boolean") => FieldKind::Switch,
        Some(kind @ ("integer" | "number")) => FieldKind::Number {
            min: number("minimum"),
            max: number("maximum"),
            step: (kind == "integer").then_some(1.0),
        },
        Some("array") => FieldKind::Choice {
            options: choices(about.get("items").unwrap_or(&Value::Null)),
            many: true,
            free: false,
        },
        _ => {
            let options = choices(about);
            if !options.is_empty() {
                FieldKind::Choice {
                    options,
                    many: false,
                    free: false,
                }
            } else if text(about, "format") == Some("date") {
                FieldKind::Date
            } else {
                FieldKind::Text { lines: 1 }
            }
        }
    }
}

/// What may be chosen: values with a title each, or values alone.
fn choices(about: &Value) -> Vec<Choice> {
    let list = |key: &str| about.get(key).and_then(Value::as_array);
    let named = list("enumNames");
    let titled = list("oneOf")
        .or_else(|| list("anyOf"))
        .into_iter()
        .flatten();
    let titled = titled.filter_map(|one| Some((text(one, "const")?, text(one, "title"))));
    let plain = list("enum").into_iter().flatten().enumerate();
    let plain = plain.filter_map(|(at, value)| {
        let name = named.and_then(|names| names.get(at)?.as_str());
        Some((value.as_str()?, name))
    });
    let choice = |(value, title): (&str, Option<&str>)| Choice {
        value: value.to_owned(),
        label: title.unwrap_or(value).to_owned(),
        help: String::new(),
        preview: String::new(),
    };
    titled.chain(plain).map(choice).collect()
}
