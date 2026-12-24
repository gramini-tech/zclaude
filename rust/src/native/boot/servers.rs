//! Which MCP servers a session has: those the person set up, for everything or for this project,
//! those of plugins, and those the project brings along where the person agreed to them.

use std::collections::BTreeMap;

use serde_json::Value;

use super::Places;
use super::settings::{Settings, json_file};
use super::skills::Plugin;
use crate::model::env::Env;
use crate::native::mcp::Server;
use crate::session::event::Fault;

/// All of them by name, and those of the project that wait for a yes.
pub fn read(
    at: &Places,
    settings: &Settings,
    plugins: &[Plugin],
    env: &Env,
) -> Result<(Vec<Server>, Vec<String>), Fault> {
    let var = |name: &str| env.get(name).map(str::to_owned);
    let mut found: BTreeMap<String, Server> = BTreeMap::new();
    let mut waiting = Vec::new();
    for plugin in plugins {
        let root = plugin.at.to_string_lossy().into_owned();
        let var = |name: &str| match name {
            "CLAUDE_PLUGIN_ROOT" => Some(root.clone()),
            name => var(name),
        };
        let mut files = vec![json_file(&plugin.at.join(".mcp.json"))];
        files.push(json_file(&plugin.at.join(".claude-plugin/plugin.json")));
        // A plugin's broken file is the plugin's fault, not a reason to stand still.
        for file in files.into_iter().flatten().flatten() {
            for (name, entry) in entries(&file) {
                let name = format!("plugin_{}_{name}", plugin.name);
                if let Some(server) = Server::of(&name, entry, &var) {
                    found.insert(name, server);
                }
            }
        }
    }
    let logins = json_file(&at.login_file)?.unwrap_or_default();
    let mine = logins
        .get("projects")
        .and_then(|p| p.get(&*at.root.to_string_lossy()));
    let listed = |key: &str| -> Vec<String> {
        let own = mine.and_then(|p| p.get(key)?.as_array());
        own.into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .chain(settings.names(&format!("/{key}")))
            .collect()
    };
    let (on, off) = (
        listed("enabledMcpjsonServers"),
        listed("disabledMcpjsonServers"),
    );
    let all_on = crate::native::gate::trust::is_agreed(at)
        || settings
            .get("/enableAllProjectMcpServers")
            .and_then(Value::as_bool)
            == Some(true);
    let projects = json_file(&at.root.join(".mcp.json"))?.unwrap_or_default();
    for (name, entry) in entries(&projects) {
        if off.contains(name) {
            continue;
        }
        if !all_on && !on.contains(name) {
            waiting.push(name.clone());
            continue;
        }
        if let Some(server) = Server::of(name, entry, &var) {
            found.insert(name.clone(), server);
        }
    }
    for table in [Some(&logins), mine].into_iter().flatten() {
        for (name, entry) in entries(table) {
            if let Some(server) = Server::of(name, entry, &var) {
                found.insert(name.clone(), server);
            }
        }
    }
    for name in listed("disabledMcpServers") {
        found.remove(&name);
    }
    Ok((found.into_values().collect(), waiting))
}

fn entries(file: &Value) -> impl Iterator<Item = (&String, &Value)> {
    file.get("mcpServers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::super::testkit::scratch;
    use super::*;
    use crate::native::mcp::How;

    #[test]
    fn a_projects_servers_wait_for_a_yes_and_the_persons_do_not() {
        let at = scratch("");
        at.work(
            ".mcp.json",
            r#"{"mcpServers":{"db":{"command":"db"},"no":{"command":"no"},"yes":{"command":"yes"}}}"#,
        );
        at.config(
            "plug/.mcp.json",
            r#"{"mcpServers":{"p":{"command":"${CLAUDE_PLUGIN_ROOT}/run"}}}"#,
        );
        let root = at.places.root.to_string_lossy().into_owned();
        let logins = serde_json::json!({
            "mcpServers": { "mine": { "url": "https://${HOST:-a.example}/mcp" }, "off": { "command": "x" } },
            "projects": { root: {
                "enabledMcpjsonServers": ["yes"], "disabledMcpjsonServers": ["no"],
                "disabledMcpServers": ["off"],
            } },
        });
        std::fs::write(&at.places.login_file, logins.to_string()).unwrap();
        let settings = Settings::read(&at.places).unwrap();
        let plugin = Plugin {
            name: "kit".to_owned(),
            at: at.places.config.join("plug"),
        };
        let env = Env::from_pairs([]);
        let (servers, waiting) = read(&at.places, &settings, &[plugin], &env).unwrap();
        let names: Vec<&str> = servers.iter().map(|s| &*s.name).collect();
        assert_eq!(names, ["mine", "plugin_kit_p", "yes"]);
        assert_eq!(waiting, ["db"]);
        assert!(
            matches!(&servers.first().unwrap().how, How::Http { url, .. } if url == "https://a.example/mcp")
        );
    }
}
