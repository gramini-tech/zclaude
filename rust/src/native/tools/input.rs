//! An input as it is plainly meant, where a model writes it a little differently from its schema.

use std::fmt::Write as _;
use std::str::Chars;

use serde::Deserialize;
use serde_json::Value;

/// An input as its tool reads it.
#[derive(Debug, PartialEq)]
pub struct Meant {
    pub input: Value,
    /// What had to be mended, for the model to look over.
    pub note: Option<String>,
}

/// The input with every list and object that came as its text, where `schema` wants the thing
/// itself. The log keeps what was sent. An error where the text is meant as one and is none.
pub fn as_meant(schema: &Value, input: &Value) -> Result<Meant, String> {
    let mut meant = Meant {
        input: input.clone(),
        note: None,
    };
    let (Some(fields), Some(all)) = (schema.get("properties"), meant.input.as_object_mut()) else {
        return Ok(meant);
    };
    for (name, value) in all {
        let wanted = fields.get(name).and_then(|field| field.get("type"));
        let (Some(wanted), Some(text)) = (wanted.and_then(Value::as_str), value.as_str()) else {
            continue;
        };
        let Some(read) = Read::of(wanted, text) else {
            continue;
        };
        let read = read.map_err(|error| {
            format!("Nothing was done: `{name}` came as text, and the text is no {wanted} ({error}). Send the {wanted} itself.")
        })?;
        if read.is_mended {
            meant.note = Some(format!(
                "`{name}` came as text that was not whole. It was read as if it had been closed where it ends: look whether anything is missing."
            ));
        }
        *value = read.value;
    }
    Ok(meant)
}

/// A list or an object, out of its text.
struct Read {
    value: Value,
    is_mended: bool,
}

impl Read {
    /// `None` where `text` is not meant as one, or where the schema wants a text.
    fn of(wanted: &str, text: &str) -> Option<serde_json::Result<Self>> {
        let is_wanted = match wanted {
            "array" => Value::is_array,
            "object" => Value::is_object,
            _ => return None,
        };
        let read = |text: &str| serde_json::from_str::<Value>(text);
        let error = match read(text) {
            Ok(value) => {
                let is_mended = false;
                return is_wanted(&value).then_some(Ok(Self { value, is_mended }));
            }
            Err(error) => error,
        };
        match read(&mended(text)) {
            Ok(value) if is_wanted(&value) => {
                let is_mended = true;
                Some(Ok(Self { value, is_mended }))
            }
            // A plain sentence is no failed list.
            _ => text
                .trim_start()
                .starts_with(['[', '{'])
                .then_some(Err(error)),
        }
    }
}

/// JSON with what models leave out of it when they write it as text: the end of the last string and
/// of what is open around it, the escape of a line break, and the second stroke of a stroke.
fn mended(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut open = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '"' => string(&mut chars, &mut out),
            '[' => open.push(']'),
            '{' => open.push('}'),
            ']' | '}' => {
                open.pop();
            }
            _ => {}
        }
    }
    out.extend(open.into_iter().rev());
    out
}

/// The rest of a string that has begun, with its end.
fn string(chars: &mut Chars<'_>, out: &mut String) {
    while let Some(c) = chars.next().filter(|c| *c != '"') {
        if c == '\\' {
            let next = chars.next().unwrap_or('\\');
            if !"\"\\/bfnrtu".contains(next) {
                out.push('\\');
            }
            out.extend([c, next]);
        } else if c.is_ascii_control() {
            let _ = write!(out, "\\u{:04x}", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out.push('"');
}

/// One, or a list of them.
pub(super) fn one_or_many<'de, D, T>(from: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either<T> {
        Many(Vec<T>),
        One(T),
    }
    Ok(match Option::<Either<T>>::deserialize(from)? {
        None => vec![],
        Some(Either::Many(all)) => all,
        Some(Either::One(one)) => vec![one],
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_list_that_came_as_its_text_is_read_and_a_text_stays_one() {
        let schema = json!({ "properties": {
            "changes": { "type": "array" }, "drop": { "type": "object" }, "run": { "type": "string" }
        } });
        let sent =
            json!({ "changes": "[{\"path\": \"a\"}]", "drop": "{\"item\": \"i1\"}", "run": "[1]" });
        let meant = json!({ "changes": [{ "path": "a" }], "drop": { "item": "i1" }, "run": "[1]" });
        let read = |sent: &Value| as_meant(&schema, sent);
        let whole = |input: &Value| {
            Ok(Meant {
                input: input.clone(),
                note: None,
            })
        };
        assert_eq!(read(&sent), whole(&meant));
        let words = json!({ "changes": "the first one", "other": "[]" });
        assert_eq!(read(&words), whole(&words));
        let broken = read(&json!({ "changes": "[{\"path\": }]" })).unwrap_err();
        assert!(broken.contains("`changes` came as text"), "{broken}");
    }

    #[test]
    fn a_text_that_was_not_closed_or_not_escaped_is_read_as_it_is_meant_and_that_is_said() {
        let schema = json!({ "properties": { "changes": { "type": "array" } } });
        let read = |text: &str| {
            let meant = as_meant(&schema, &json!({ "changes": text })).unwrap();
            assert!(meant.note.unwrap().contains("look whether"), "{text}");
            meant.input["changes"].clone()
        };
        assert_eq!(
            read(r#"[{"path": "a", "old": "x {", "new": "y [\"1\"]\n"#),
            json!([{ "path": "a", "old": "x {", "new": "y [\"1\"]\n" }])
        );
        assert_eq!(
            read("[{\"path\": \"a\", \"create\": \"one\n\ttwo\"}]"),
            json!([{ "path": "a", "create": "one\n\ttwo" }])
        );
        assert_eq!(
            read(r#"[{"find": "take\(1\)"}]"#),
            json!([{ "find": r"take\(1\)" }])
        );
    }
}
