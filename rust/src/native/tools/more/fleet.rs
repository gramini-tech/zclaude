//! The fleet, as a server of tools that needs no server.

use serde_json::Value;

use super::{Cx, Done};
use crate::native::speaker::{FLEET, Speaker, offers};
use crate::session::block::Block;

/// The call of the fleet that `tool` names, if it is one.
pub fn called(tool: &str) -> Option<&str> {
    let name = tool.strip_prefix(FLEET)?.strip_prefix('.')?;
    offers(name).then_some(name)
}

pub async fn call(name: &str, input: &Value, cx: &Cx) -> Done {
    let speaker = Speaker::from(cx);
    let said = tokio::select! {
        said = speaker.says(name, input) => said,
        () = cx.cancel.cancelled() => return Done::stopped(),
    };
    said.map_or_else(Done::failed, |said| Done::ok(vec![Block::text(said)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_calls_are_named_as_those_of_a_server() {
        assert_eq!(called("fleet.start"), Some("start"));
        for other in ["fleet.stop", "fleet", "fleets.who", "x.fleet.who"] {
            assert_eq!(called(other), None, "{other}");
        }
    }
}
