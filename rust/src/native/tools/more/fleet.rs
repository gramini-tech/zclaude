//! The fleet, as a server of tools that needs no server: the user's other machines and the main
//! agents on them. The daemon answers; it knows them all.

use std::sync::LazyLock;

use serde_json::{Map, Value, json};

use super::super::word::Given;
use super::{Cx, Done};
use crate::native::gate::act::Act;
use crate::native::mcp::Card;
use crate::session::block::Block;

/// What it is called by, as a server would be.
pub const FLEET: &str = "fleet";

const TELL: &str = "tell";

/// The person, among those who can be written to.
const OWNER: &str = "owner";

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

/// What `input` says to the person, if it is a word to them.
fn to_owner(name: &str, input: &Value) -> Option<Given> {
    let to = input.get("to").filter(|_| name == TELL)?.as_array()?;
    to.iter().any(|one| one == OWNER).then(|| Given::of(input))
}

/// What a call does. What a session does that it starts is judged there, as here.
pub fn acts(name: &str, input: &Value) -> Vec<Act> {
    to_owner(name, input).map_or_else(
        || {
            let tool = format!("{FLEET}.{name}");
            vec![Act::harmless(
                "Fleet",
                json!({ "use": tool, "input": input }),
            )]
        },
        |word| word.acts(),
    )
}

pub async fn call(name: &str, input: &Value, cx: &Cx) -> Done {
    if let Some(word) = to_owner(name, input) {
        let all = input.get("to").and_then(Value::as_array);
        if all.is_some_and(|all| all.len() > 1) {
            return Done::failed(
                "Write to the owner by themselves, and to sessions in a call of their own.",
            );
        }
        return cx.blocking(|cx| word.told(cx)).await;
    }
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

    #[tokio::test]
    async fn a_word_to_the_owner_stays_in_the_session_and_reads_what_it_names() {
        let (_dir, cx) = crate::native::tools::testkit::cx();
        std::fs::write(cx.cwd.join("plan.md"), "# Faster start\n").unwrap();
        let input =
            json!({ "to": ["owner"], "text": "Ready.", "plan": "plan.md", "answers": true });
        let acts = acts(TELL, &input);
        assert_eq!((acts.len(), &acts[0]), (2, &Act::read("plan.md")));
        call(TELL, &input, &cx).await;
        let events = cx.journal.events().unwrap();
        let crate::session::event::Body::Rang(word) = &events.last().unwrap().body else {
            panic!("nothing was said");
        };
        assert!(word.answers == crate::session::word::Answers::Read && word.plan.is_some());
        let both = json!({ "to": ["owner", "den/t1"], "text": "Hello" });
        let refused = call(TELL, &both, &cx).await;
        assert_ne!(refused.how, crate::session::event::RunEnd::Ok);
        assert_eq!(super::acts("who", &json!({}))[0].tool, "Fleet");
    }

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
