//! An input as it is plainly meant, where a model writes it a little differently from its schema.

use serde::Deserialize;
use serde_json::Value;

/// The input with every list and object that came as its text, where `schema` wants the thing
/// itself. The log keeps what was sent.
pub fn as_meant(schema: &Value, input: &Value) -> Value {
    let mut input = input.clone();
    let (Some(fields), Some(all)) = (schema.get("properties"), input.as_object_mut()) else {
        return input;
    };
    for (name, value) in all {
        let wanted = fields.get(name).and_then(|field| field.get("type"));
        let read = value
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok());
        match (wanted.and_then(Value::as_str), read) {
            (Some("array"), Some(read)) if read.is_array() => *value = read,
            (Some("object"), Some(read)) if read.is_object() => *value = read,
            _ => {}
        }
    }
    input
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
        assert_eq!(as_meant(&schema, &sent), meant);
        let broken = json!({ "changes": "[{", "other": "[]" });
        assert_eq!(as_meant(&schema, &broken), broken);
    }
}
