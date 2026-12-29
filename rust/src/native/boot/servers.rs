//! Which MCP servers a session has: those the person set up, for everything or for this project,
//! those of plugins, and those the project brings along where the person agreed to them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

use super::Places;
use super::settings::{Settings, json_file};
use super::skills::Plugin;
use crate::model::env::Env;
use crate::native::mcp::own;
use crate::native::mcp::{SESSION, Server};
use crate::session::event::Fault;

/// Where what servers offer is remembered.
#[must_use]
pub fn cache(at: &Places) -> PathBuf {
    at.home.join("cache").join("mcp")
}

/// The servers of a folder, for whoever needs nothing else of what a session starts from.
pub fn of(at: &Places, env: &Env) -> Result<(Vec<Server>, Vec<String>), Fault> {
    let settings = Settings::read(at)?;
    let plugins = super::skills::plugins(at, &settings);
    read(at, &settings, &plugins, env)
}

/// A variable that an entry names, in the project at `root`.
fn variable(name: &str, root: &str, env: &Env) -> Option<String> {
    let known = match name {
        "CLAUDE_PROJECT_DIR" => root,
        "CLAUDE_SESSION_ID" => SESSION,
        name => env.get(name)?,
    };
    Some(known.to_owned())
}

/// All of them by name, and those of the project that wait for a yes.
pub fn read(
    at: &Places,
    settings: &Settings,
    plugins: &[Plugin],
    env: &Env,
) -> Result<(Vec<Server>, Vec<String>), Fault> {
    let root = at.root.to_string_lossy().into_owned();
    let var = |name: &str| variable(name, &root, env);
    let logins = json_file(&at.login_file)?.unwrap_or_default();
    let mine = logins.get("projects").and_then(|p| p.get(&root));
    let listed = |key: &str| -> Vec<String> {
        let own = mine.and_then(|p| p.get(key)?.as_array());
        own.into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .chain(settings.names(&format!("/{key}")))
            .collect()
    };
    let mut found: Found = plugins.iter().flat_map(|p| of_plugin(p, &var)).collect();

    let (on, off) = (
        listed("enabledMcpjsonServers"),
        listed("disabledMcpjsonServers"),
    );
    let all_on = crate::native::gate::trust::is_agreed(at)
        || settings.get("/enableAllProjectMcpServers") == Some(&Value::Bool(true));
    let projects = json_file(&own::of_project(&at.root))?.unwrap_or_default();
    let (agreed, waiting): (Vec<_>, Vec<_>) = entries(&projects)
        .filter(|(name, _)| !off.contains(name))
        .partition(|(name, _)| all_on || on.contains(name));
    found.extend(known(agreed.into_iter(), &var));

    let ours = json_file(&own::everywhere(&at.home))?.unwrap_or_default();
    for table in [Some(&logins), Some(&ours), mine].into_iter().flatten() {
        found.extend(known(entries(table), &var));
    }
    let ours_off = own::off(&ours, &at.root);
    for name in listed("disabledMcpServers").into_iter().chain(ours_off) {
        found.remove(&name);
    }
    let waiting = waiting.into_iter().map(|(name, _)| name.clone()).collect();
    Ok((found.into_values().collect(), waiting))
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

/// The servers that a plugin brings along. Its broken file is its fault, and no reason to stand
/// still.
fn of_plugin(plugin: &Plugin, var: Var<'_>) -> Found {
    let [root, data] = [&plugin.at, &plugin.data].map(|at| at.to_string_lossy().into_owned());
    let var = |name: &str| match name {
        "CLAUDE_PLUGIN_ROOT" => Some(root.clone()),
        "CLAUDE_PLUGIN_DATA" => Some(data.clone()),
        name => var(name),
    };
    let read = |file| json_file(&plugin.at.join(file)).ok().flatten();
    let files = [".mcp.json", ".claude-plugin/plugin.json"].map(read);
    let entries = files.iter().flatten().flat_map(entries);
    let named = entries.map(|(name, entry)| (format!("plugin_{}_{name}", plugin.name), entry));
    let server = |(name, entry): (String, &Value)| {
        let server = Server::of(&name, entry, &var)?;
        Some((name, server))
    };
    named.filter_map(server).collect()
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
            data: at.places.config.join("plugins/data/kit-shop"),
        };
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
