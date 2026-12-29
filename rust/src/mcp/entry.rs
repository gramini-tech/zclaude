//! What a command line says about an MCP server.

use serde_json::{Map, Value, json};

use super::servers::USAGE;
use crate::accounts::cmd_model::settings;
use crate::model::cli::{CliError, Parsed};
use crate::native::mcp::Given;

/// What a command line says about a server, in the form that every harness reads.
pub fn entry(parsed: &Parsed) -> Result<Value, CliError> {
    let set = parsed
        .value("set")
        .map(settings)
        .transpose()?
        .unwrap_or_default();
    let mut entry = Map::new();
    let (kind, about) = match (parsed.arg(2), parsed.passthrough.split_first()) {
        (Some(url), None) => {
            entry.insert("url".to_owned(), url.into());
            ("http", "headers")
        }
        (None, Some((program, args))) => {
            entry.insert("command".to_owned(), program.as_str().into());
            entry.insert("args".to_owned(), args.into());
            ("stdio", "env")
        }
        _ => {
            return Err(CliError::usage(USAGE).with_hint(
                "A server is an address, or a command after `--`. --set name=value gives it headers or variables.",
            ));
        }
    };
    entry.insert("type".to_owned(), kind.into());
    if !set.is_empty() {
        entry.insert(about.to_owned(), json!(set));
    }
    if let Some(id) = parsed.value("client-id") {
        let mut oauth = json!({ "clientId": id });
        if let (Some(port), Some(oauth)) = (port(parsed)?, oauth.as_object_mut()) {
            oauth.insert("callbackPort".to_owned(), port.into());
        }
        entry.insert("oauth".to_owned(), oauth);
    }
    Ok(Value::Object(entry))
}

fn port(parsed: &Parsed) -> Result<Option<u16>, CliError> {
    let port = parsed.value("callbackPort").map(str::parse).transpose();
    port.map_err(|_| CliError::usage("--callback-port takes the number of a port."))
}

/// What there is to know about a sign-in: what the entry says, and the command line over it.
pub fn given(parsed: &Parsed, entry: Given) -> Result<Given, CliError> {
    let said = |key: &str| parsed.value(key).map(str::to_owned);
    Ok(Given {
        client_id: said("client-id").or(entry.client_id),
        client_secret: said("client-secret").or(entry.client_secret),
        callback_port: port(parsed)?.or(entry.callback_port),
        ..entry
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::cli;

    #[test]
    fn a_command_line_becomes_an_entry_that_every_harness_reads() {
        let of = |line: &str| {
            let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
            entry(&cli::parse(&words).unwrap().shifted())
        };
        assert_eq!(
            of("setup mcp add db https://db.example/mcp --set X-Team=a --client-id c --callback-port 90").unwrap(),
            json!({ "url": "https://db.example/mcp", "type": "http", "headers": { "X-Team": "a" },
                "oauth": { "clientId": "c", "callbackPort": 90 } })
        );
        assert_eq!(
            of("setup mcp add db --set KEY=1 -- db-server --fast").unwrap(),
            json!({ "command": "db-server", "args": ["--fast"], "type": "stdio", "env": { "KEY": "1" } })
        );
        assert!(of("setup mcp add db").is_err());
        assert!(of("setup mcp add db https://a.example -- b").is_err());
    }
}
