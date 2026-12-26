//! The tools of an Anthropic request and which one it must take, read once for every dialect.

use serde_json::Value;

use super::s;
use crate::providers::Unsupported;

/// A tool that the caller runs itself: a name and the schema of its input.
pub(super) struct Function<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub schema: &'a Value,
}

/// The request's tools in a dialect's own `form`, `None` when it has none. One of the provider's own
/// (a hosted search) has no input schema and no translation.
pub(super) fn written(
    body: &Value,
    form: impl Fn(&Function) -> Result<Value, Unsupported>,
) -> Result<Option<Value>, Unsupported> {
    let tools = match body.get("tools") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(tools)) => tools.iter().map(|tool| form(&function(tool)?)),
        Some(_) => return Err(Unsupported("tools is not an array".to_owned())),
    };
    let tools = tools.collect::<Result<Vec<_>, _>>()?;
    Ok((!tools.is_empty()).then_some(Value::Array(tools)))
}

fn function(tool: &Value) -> Result<Function<'_>, Unsupported> {
    let name = s(tool, "name").ok_or_else(|| Unsupported("a tool with no name".to_owned()))?;
    let schema = tool.get("input_schema").filter(|v| v.is_object());
    let schema = schema.ok_or_else(|| {
        let kind = s(tool, "type").unwrap_or("custom");
        Unsupported(format!(
            "tool {name} of type {kind} has no input schema; only functions can be offered"
        ))
    })?;
    Ok(Function {
        name,
        description: s(tool, "description"),
        schema,
    })
}

/// The request's `tool_choice` as a dialect writes it, if it has one: what stands for the model's
/// own choice, for no tool and for any tool, and how one tool is named.
pub(super) fn choice(
    body: &Value,
    [auto, none, any]: [Value; 3],
    tool: impl Fn(&str) -> Value,
) -> Result<Option<Value>, Unsupported> {
    let Some(choice) = body.get("tool_choice").filter(|c| !c.is_null()) else {
        return Ok(None);
    };
    match s(choice, "type") {
        Some("auto") => Ok(Some(auto)),
        Some("none") => Ok(Some(none)),
        Some("any") => Ok(Some(any)),
        Some("tool") => Ok(Some(tool(s(choice, "name").unwrap_or_default()))),
        other => Err(Unsupported(format!(
            "tool_choice {other:?} has no translation"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_tool_without_a_name_or_a_schema_is_refused_by_what_it_lacks() {
        let of = |tools: Value| written(&json!({ "tools": tools }), |f| Ok(json!(f.name)));
        let one = json!([{"name": "a", "input_schema": {}}]);
        assert_eq!(of(one).unwrap(), Some(json!(["a"])));
        for none in [Value::Null, json!([])] {
            assert_eq!(of(none).unwrap(), None, "no provider is sent an empty list");
        }
        let why = |tools| of(tools).unwrap_err().0;
        assert!(why(json!({})).contains("not an array"));
        assert!(why(json!([{"input_schema": {}}])).contains("no name"));
        let hosted = json!([{"name": "find", "type": "hosted_1"}]);
        assert!(why(hosted).contains("tool find of type hosted_1"));
    }
}
