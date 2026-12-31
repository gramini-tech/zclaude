//! The MCP servers of cdeck's list for a window of Claude Code, whichever account it is on. Claude
//! Code reads them from a file and refuses all of them where it does not know the kind of one, so
//! agents, which Native alone speaks to, are left out.

use serde_json::{Map, Value, json};

use super::modes::is_a_session;
use crate::model::paths::Home;
use crate::model::store::{Read, read_json, write_json_atomic};
use crate::native::mcp::{How, Server, Speaks, own};

/// The person wants no server but those that they name.
const STRICT: &str = "--strict-mcp-config";
/// With `=`: of the words that follow by themselves it would take the prompt for a file too.
const WITH: &str = "--mcp-config=";

fn is_a_tool(name: &str, entry: &Value) -> bool {
    let server = Server::of(name, entry, &|_| Some(String::new()));
    server.is_some_and(|server| match server.how {
        How::Program { .. } => true,
        How::Http(http) => http.speaks != Speaks::Agent,
    })
}

/// `args` with the servers, where they start a session and there are any.
#[must_use]
pub fn with_the_servers(mut args: Vec<String>, input: &[String], home: &Home) -> Vec<String> {
    if !is_a_session(input) || args.iter().any(|arg| arg == STRICT) {
        return args;
    }
    let Read::Json(list) = read_json(&own::everywhere(home.root())) else {
        return args;
    };
    let all = list.get(own::SERVERS).and_then(Value::as_object);
    let all = all.into_iter().flatten();
    let tools = all.filter(|(name, entry)| is_a_tool(name, entry));
    let tools: Map<String, Value> = tools.map(|(n, e)| (n.clone(), e.clone())).collect();
    if tools.is_empty() {
        return args;
    }
    let file = home.root().join("mcp-claude.json");
    // A window that starts at the same moment reads the one or the other, and both are the same.
    if let Err(why) = write_json_atomic(&file, &json!({ own::SERVERS: tools }), 0o600) {
        tracing::warn!(%why, "Claude Code is not given the MCP servers");
        return args;
    }
    args.insert(0, format!("{WITH}{}", file.display()));
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn a_window_has_the_tools_of_the_list_and_no_agent() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let with = |line: &str| with_the_servers(words(line), &words(line), &home);
        assert_eq!(with("-p hi"), words("-p hi"), "no list");
        let list = own::everywhere(home.root());
        let agent = json!({ "type": "a2a", "url": "https://a.example" });
        own::add(&list, "helper", agent).unwrap();
        assert_eq!(with("-p hi"), words("-p hi"), "none that it knows");
        let run = json!({ "type": "stdio", "command": "${TOOLS}/db", "env": { "KEY": "k" } });
        own::add(&list, "db", run.clone()).unwrap();
        let args = with("-p hi");
        assert_eq!(args[1..], words("-p hi"));
        let file = args[0].strip_prefix("--mcp-config=").unwrap();
        let text = std::fs::read_to_string(file).unwrap();
        let given: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(given, json!({ "mcpServers": { "db": run } }));
        for line in ["mcp list", "--version", "--strict-mcp-config -p hi"] {
            assert_eq!(with(line), words(line));
        }
    }
}
