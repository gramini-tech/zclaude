//! Which MCP servers a session has: those the person set up, for everything or for this project,
//! those of plugins, and those the project brings along where the person agreed to them.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use super::Places;
use super::settings::{Settings, json_file};
use crate::model::env::Env;
use crate::native::mcp::own;
use crate::native::mcp::{How, SESSION, Server};
use crate::native::plugins::{self, Plugin};
use crate::session::event::Fault;
use policy::Policy;

mod policy;

/// Where what servers offer is remembered.
#[must_use]
pub fn cache(at: &Places) -> PathBuf {
    at.home.join("cache").join("mcp")
}

/// The servers of a folder, for whoever needs nothing else of what a session starts from.
pub fn of(at: &Places, env: &Env) -> Result<(Vec<Server>, Vec<String>), Fault> {
    let settings = Settings::read(at)?;
    let plugins = plugins::on(at, &settings);
    read(at, &settings, &plugins, env)
}

/// The variables that entries name.
struct Variables<'a> {
    /// The project's folder.
    root: &'a str,
    /// Those that the settings add.
    own: Vec<(String, String)>,
    env: &'a Env,
}

impl Variables<'_> {
    fn get(&self, name: &str) -> Option<String> {
        let known = match name {
            "CLAUDE_PROJECT_DIR" => self.root,
            "CLAUDE_SESSION_ID" => SESSION,
            name => {
                let own = self.own.iter().find(|(known, _)| known == name);
                own.map(|(_, value)| value.as_str())
                    .or_else(|| self.env.get(name))?
            }
        };
        Some(known.to_owned())
    }

    /// How long a call may take where a server's entry does not say.
    fn limit(&self) -> Option<Duration> {
        let ms = self.get("MCP_TOOL_TIMEOUT")?.trim().parse().ok()?;
        (ms > 0).then(|| Duration::from_millis(ms))
    }
}

/// Those of `found` that the settings let in, by name.
fn let_in(found: Found, settings: &Settings, limit: Option<Duration>) -> Vec<Server> {
    let policy = Policy::of(settings);
    let found = found.into_values().filter(|server| policy.lets(server));
    let limited = found.map(|server| Server {
        limit: server.limit.or(limit),
        ..server
    });
    limited.collect()
}

/// What Claude Code's record of the person and the settings say by name.
struct Listed<'a> {
    settings: &'a Settings,
    /// The record's part about this project.
    mine: Option<&'a Value>,
}

impl Listed<'_> {
    fn names(&self, key: &str) -> Vec<String> {
        let own = self.mine.and_then(|p| p.get(key)?.as_array());
        let own = own.into_iter().flatten().filter_map(Value::as_str);
        let set = self.settings.names(&format!("/{key}"));
        own.map(str::to_owned).chain(set).collect()
    }
}

/// The project's own servers that the person agreed to, and the names of those that wait for a yes.
fn of_project(
    at: &Places,
    listed: &Listed<'_>,
    var: Var<'_>,
) -> Result<(Found, Vec<String>), Fault> {
    let on = listed.names("enabledMcpjsonServers");
    let off = listed.names("disabledMcpjsonServers");
    let all_on = crate::native::gate::trust::is_agreed(at)
        || listed.settings.is_on("/enableAllProjectMcpServers");
    let projects = json_file(&own::of_project(&at.root))?.unwrap_or_default();
    let (agreed, waiting): (Vec<_>, Vec<_>) = entries(&projects)
        .filter(|(name, _)| !off.contains(name))
        .partition(|(name, _)| all_on || on.contains(name));
    let waiting = waiting.into_iter().map(|(name, _)| name.clone()).collect();
    Ok((known(agreed.into_iter(), var), waiting))
}

/// All of them by name, and those of the project that wait for a yes.
pub fn read(
    at: &Places,
    settings: &Settings,
    plugins: &[Arc<Plugin>],
    env: &Env,
) -> Result<(Vec<Server>, Vec<String>), Fault> {
    let root = at.root.to_string_lossy().into_owned();
    let variables = Variables {
        root: &root,
        own: settings.env(),
        env,
    };
    let var = |name: &str| variables.get(name);
    let logins = json_file(&at.login_file)?.unwrap_or_default();
    let mine = logins.get("projects").and_then(|p| p.get(&root));
    let listed = Listed { settings, mine };

    let mut found: Found = plugins.iter().flat_map(|p| of_plugin(p, &var)).collect();
    let (agreed, waiting) = of_project(at, &listed, &var)?;
    found.extend(agreed);
    let ours = json_file(&own::everywhere(&at.home))?.unwrap_or_default();
    let tables = [Some(&logins), Some(&ours), mine, at.given.as_ref()];
    found.extend(
        tables
            .into_iter()
            .flatten()
            .flat_map(|table| known(entries(table), &var)),
    );
    let off = listed.names("disabledMcpServers");
    let off: Vec<String> = off.into_iter().chain(own::off(&ours, &at.root)).collect();
    found.retain(|name, _| !off.contains(name));
    Ok((let_in(found, settings, variables.limit()), waiting))
}

/// Those that a role describes in its own head.
#[must_use]
pub fn described(all: &Value, env: &Env) -> Vec<Server> {
    let var = |name: &str| env.get(name).map(str::to_owned);
    let all = all.as_object().into_iter().flatten();
    known(all, &var).into_values().collect()
}

type Found = BTreeMap<String, Server>;
type Var<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The entries that make sense, by name.
fn known<'a>(entries: impl Iterator<Item = (&'a String, &'a Value)>, var: Var<'_>) -> Found {
    let server = |(name, entry): (&String, &Value)| {
        let server = Server::of(name, entry, var)?;
        Some((name.clone(), server))
    };
    entries.filter_map(server).collect()
}

/// The servers that a plugin brings along.
fn of_plugin(plugin: &Plugin, var: Var<'_>) -> Found {
    let folders = [("ROOT", &plugin.at), ("DATA", &plugin.data)];
    let folders = folders.map(|(name, at)| {
        let name = format!("CLAUDE_PLUGIN_{name}");
        (name, at.to_string_lossy().into_owned())
    });
    let var = |name: &str| {
        let folder = folders.iter().find(|(known, _)| known == name);
        let folder = folder.map(|(_, at)| at.clone());
        folder
            .or_else(|| plugin.setting(name))
            .or_else(|| var(name))
    };
    let server = |(name, entry): (String, Value)| {
        let name = format!("plugin_{}_{name}", plugin.name);
        let mut server = Server::of(&name, &entry, &var)?;
        if let How::Program { env, .. } = &mut server.how {
            env.extend(folders.clone());
        }
        Some((name, server))
    };
    plugin.servers().into_iter().filter_map(server).collect()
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
        let plugin = plugins::in_folder("kit@shop", at.places.config.join("plug"), PathBuf::new());
        let env = Env::from_pairs([]);
        let (servers, waiting) = read(&at.places, &settings, &[plugin], &env).unwrap();
        let names: Vec<&str> = servers.iter().map(|s| &*s.name).collect();
        assert_eq!(names, ["mine", "plugin_kit_p", "yes"]);
        assert_eq!(waiting, ["db"]);
        assert!(
            matches!(&servers.first().unwrap().how, How::Http(http) if http.url == "https://a.example/mcp")
        );
    }
}
