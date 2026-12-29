//! Whether a JSON value is what a JSON Schema asks for: as much of the schema language as people write by
//! hand. What it does not know, it passes over.

use serde_json::Value;

/// How deep a schema may refer to itself.
const DEPTH: usize = 32;

/// What does not fit, each with its place; empty when all does.
#[must_use]
pub fn misfits(schema: &Value, value: &Value) -> Vec<String> {
    let mut found = Vec::new();
    Check { root: schema }.look(schema, value, "", DEPTH, &mut found);
    found
}

/// A bound: its keyword, whether a figure keeps to it, and how that is said.
type Bound = (&'static str, fn(f64, f64) -> bool, &'static str);

const NUMBER: [Bound; 4] = [
    ("minimum", |is, wanted| is >= wanted, "at least"),
    ("maximum", |is, wanted| is <= wanted, "at most"),
    ("exclusiveMinimum", |is, wanted| is > wanted, "more than"),
    ("exclusiveMaximum", |is, wanted| is < wanted, "less than"),
];

const LETTERS: [Bound; 2] = [
    ("minLength", |is, wanted| is >= wanted, "at least"),
    ("maxLength", |is, wanted| is <= wanted, "at most"),
];

const ITEMS: [Bound; 2] = [
    ("minItems", |is, wanted| is >= wanted, "at least"),
    ("maxItems", |is, wanted| is <= wanted, "at most"),
];

struct Check<'a> {
    root: &'a Value,
}

impl Check<'_> {
    fn look(&self, schema: &Value, value: &Value, at: &str, depth: usize, found: &mut Vec<String>) {
        if schema == &Value::Bool(false) {
            found.push(format!("{} is not wanted", place(at)));
        }
        if let Some(named) = self.named(schema).filter(|_| depth > 0) {
            self.look(named, value, at, depth - 1, found);
        }
        found.extend(simple(schema, value).map(|why| format!("{} {why}", place(at))));
        self.any(schema, value, at, depth, found);
        match value {
            Value::Object(_) => self.object(schema, value, at, depth, found),
            Value::Array(items) => {
                let of = schema.get("items").unwrap_or(&Value::Null);
                for (n, item) in items.iter().enumerate() {
                    self.look(of, item, &format!("{at}/{n}"), depth, found);
                }
            }
            _ => {}
        }
    }

    /// The schema that a `$ref` within this one means.
    fn named(&self, schema: &Value) -> Option<&Value> {
        let name = schema.get("$ref")?.as_str()?.strip_prefix('#')?;
        self.root.pointer(name)
    }

    fn any(&self, schema: &Value, value: &Value, at: &str, depth: usize, found: &mut Vec<String>) {
        let list = |key: &str| schema.get(key).and_then(Value::as_array);
        for part in list("allOf").into_iter().flatten() {
            self.look(part, value, at, depth, found);
        }
        let fits = |part: &&Value| {
            let mut wrong = Vec::new();
            self.look(part, value, at, depth, &mut wrong);
            wrong.is_empty()
        };
        if let Some(parts) = list("anyOf")
            && !parts.iter().any(|part| fits(&part))
        {
            found.push(format!("{} fits none of the forms in anyOf", place(at)));
        }
        if let Some(parts) = list("oneOf") {
            let count = parts.iter().filter(fits).count();
            if count != 1 {
                found.push(format!("{} fits {count} of the forms in oneOf", place(at)));
            }
        }
    }

    fn object(
        &self,
        schema: &Value,
        value: &Value,
        at: &str,
        depth: usize,
        found: &mut Vec<String>,
    ) {
        let required = schema.get("required").and_then(Value::as_array);
        let required = required.into_iter().flatten().filter_map(Value::as_str);
        let missing = required.filter(|key| value.get(key).is_none());
        found.extend(missing.map(|key| format!("{} has no {key:?}", place(at))));
        let known = schema.get("properties");
        let rest = schema.get("additionalProperties").unwrap_or(&Value::Null);
        for (key, item) in value.as_object().into_iter().flatten() {
            let of = known.and_then(|known| known.get(key)).unwrap_or(rest);
            self.look(of, item, &format!("{at}/{key}"), depth, found);
        }
    }
}

fn place(at: &str) -> &str {
    if at.is_empty() { "The whole" } else { at }
}

/// What is wrong with a value itself, whatever is inside it.
fn simple(schema: &Value, value: &Value) -> impl Iterator<Item = String> {
    let bounds: (&[Bound], f64) = match value {
        Value::Number(number) => (&NUMBER, number.as_f64().unwrap_or_default()),
        Value::String(text) => (&LETTERS, count(text.chars().count())),
        Value::Array(items) => (&ITEMS, count(items.len())),
        _ => (&[], 0.0),
    };
    let (bounds, is) = bounds;
    let out = bounds.iter().filter_map(move |(key, holds, words)| {
        let wanted = schema.get(key)?.as_f64()?;
        (!holds(is, wanted)).then(|| format!("is {is}, and is to be {words} {wanted}"))
    });
    let words = [
        kind(schema, value),
        one_of(schema, value),
        pattern(schema, value),
    ];
    let words = words.into_iter().flatten();
    words.chain(out).collect::<Vec<_>>().into_iter()
}

#[allow(clippy::cast_precision_loss)] // far below what a double holds exactly
const fn count(n: usize) -> f64 {
    n as f64
}

fn kind(schema: &Value, value: &Value) -> Option<String> {
    let wanted = schema.get("type")?;
    let names: Vec<&str> = match wanted {
        Value::Array(all) => all.iter().filter_map(Value::as_str).collect(),
        one => one.as_str().into_iter().collect(),
    };
    let is = |name: &&str| match *name {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
        "number" => value.is_number(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => true,
    };
    (!names.iter().any(is)).then(|| format!("is no {}", names.join(" or ")))
}

fn one_of(schema: &Value, value: &Value) -> Option<String> {
    if let Some(only) = schema.get("const").filter(|only| *only != value) {
        return Some(format!("is not {only}"));
    }
    let all = schema.get("enum")?.as_array()?;
    (!all.contains(value)).then(|| format!("is none of {}", Value::Array(all.clone())))
}

fn pattern(schema: &Value, value: &Value) -> Option<String> {
    let pattern = schema.get("pattern")?.as_str()?;
    let is_match = regex::Regex::new(pattern).ok()?.is_match(value.as_str()?);
    (!is_match).then(|| format!("does not match {pattern}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_value_is_held_to_its_schema_and_each_misfit_has_its_place() {
        let schema = json!({
            "type": "object", "required": ["name", "tags"], "additionalProperties": false,
            "properties": {
                "name": { "type": "string", "minLength": 2, "pattern": "^[a-z]+$" },
                "age": { "type": ["integer", "null"], "minimum": 0 },
                "kind": { "enum": ["a", "b"] },
                "tags": { "type": "array", "maxItems": 2, "items": { "$ref": "#/$defs/tag" } },
                "next": { "$ref": "#" },
                "one": { "oneOf": [{ "type": "string" }, { "type": "number" }] }
            },
            "$defs": { "tag": { "type": "string" } }
        });
        let fits = json!({ "name": "ada", "age": null, "kind": "a", "tags": ["x"], "one": 1,
                           "next": { "name": "bo", "tags": [] } });
        assert_eq!(misfits(&schema, &fits), [""; 0]);
        let wrong = json!({ "name": "A", "age": 1.5, "kind": "c", "tags": [1, "x", "y"], "one": true, "more": 1 });
        let found = misfits(&schema, &wrong).join("\n");
        for part in [
            "/name is 1, and is to be at least 2",
            "/name does not match",
            "/age is no integer or null",
            "/kind is none of",
            "/tags is 3, and is to be at most 2",
            "/tags/0 is no string",
            "/one fits 0 of",
            "/more is not wanted",
        ] {
            assert!(found.contains(part), "{part} is not in\n{found}");
        }
        assert_eq!(misfits(&schema, &json!([])), ["The whole is no object"]);
        assert_eq!(
            misfits(&schema, &json!({ "name": "ada" })),
            ["The whole has no \"tags\""]
        );
    }
}
