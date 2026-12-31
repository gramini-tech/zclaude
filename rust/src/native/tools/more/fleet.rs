//! The fleet, as a server of tools that needs no server: the user's other machines and the main
//! agents on them. The daemon answers; it knows them all.

use std::sync::LazyLock;

use serde_json::{Map, Value, json};

use super::{Cx, Done};
use crate::native::mcp::Card;
use crate::session::block::Block;

/// What it is called by, as a server would be.
pub const FLEET: &str = "fleet";

static CARD: LazyLock<Card> = LazyLock::new(|| {
    // A test reads it.
    serde_json::from_str(include_str!("../../../../assets/fleet.json")).unwrap_or_default()
});

/// What it offers.
pub fn card() -> Card {
    CARD.clone()
}

/// The call of the fleet that `tool` names, if it is one.
pub fn called(tool: &str) -> Option<&str> {
    let name = tool.strip_prefix(FLEET)?.strip_prefix('.')?;
    CARD.tool(name).map(|_| name)
}

pub async fn call(name: &str, input: &Value, cx: &Cx) -> Done {
    let input = if input.is_null() {
        json!({})
    } else {
        input.clone()
    };
    let asked = Value::Object(Map::from_iter([(name.to_owned(), input)]));
    let own = cx.journal.opened().id.clone();
    let said = tokio::select! {
        said = cx.team.fleet(&own, &asked) => said,
        () = cx.cancel.cancelled() => return Done::stopped(),
    };
    match said {
        Ok(said) => {
            let text = said.get("said").and_then(Value::as_str);
            Done::ok(vec![Block::text(text.unwrap_or_default())])
        }
        Err(why) => Done::failed(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_three_tools_are_called_as_those_of_a_server() {
        let tools: Vec<String> = card().tools.into_iter().map(|tool| tool.name).collect();
        assert_eq!(tools, ["who", "tell", "start"]);
        assert_eq!(called("fleet.start"), Some("start"));
        for other in ["fleet.stop", "fleet", "fleets.who", "x.fleet.who"] {
            assert_eq!(called(other), None, "{other}");
        }
    }
}
