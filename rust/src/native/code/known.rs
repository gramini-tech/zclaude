//! The language servers that plugins name. None is fetched: each is a program of this machine.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::native::mcp::filled;
use crate::native::plugins::Plugin;

/// How a server starts here where its plugin does not say otherwise: without what would run the
/// project's own code or hold up the commands of the sessions.
const WAYS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/code-servers.json"
));
static USUAL: LazyLock<BTreeMap<String, Usual>> =
    LazyLock::new(|| serde_json::from_str(WAYS).unwrap_or_default());

#[derive(Debug, Clone, Default, Deserialize)]
struct Usual {
    /// What the person has to run once. The server would do it itself, which the fence refuses, and
    /// then goes without a word.
    first: Option<String>,
    options: Value,
}

fn usual(command: &str) -> Option<&'static Usual> {
    USUAL.get(std::path::Path::new(command).file_stem()?.to_str()?)
}

/// What the person has to run once before the program `command` knows all that it can.
#[must_use]
pub fn first(command: &str) -> Option<&'static str> {
    usual(command)?.first.as_deref()
}

/// Large projects take a while to be read.
const START: u64 = 60_000;

/// A program that knows languages.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Known {
    #[serde(skip)]
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// What the protocol calls the language of files, by the ending of their names.
    pub extension_to_language: BTreeMap<String, String>,
    #[serde(default)]
    pub initialization_options: Value,
    #[serde(default)]
    pub settings: Value,
    /// Another folder than the project's.
    pub workspace_folder: Option<PathBuf>,
    startup_timeout: Option<u64>,
    transport: Option<String>,
}

impl Known {
    fn of(plugin: &Plugin, name: String, entry: Value) -> Option<Self> {
        let read = serde_json::from_value::<Self>(entry);
        let read = read.inspect_err(|why| tracing::debug!(name, %why, "no language server"));
        let known = read.ok()?;
        if known.transport.as_deref().is_some_and(|by| by != "stdio") {
            return None;
        }
        let var = |name: &str| plugin.variable(name).or_else(|| std::env::var(name).ok());
        let fill = |text: &String| filled(text, &var);
        Some(Self {
            name,
            command: fill(&known.command),
            args: known.args.iter().map(fill).collect(),
            env: known
                .env
                .iter()
                .map(|(key, value)| (key.clone(), fill(value)))
                .collect(),
            ..known
        })
    }

    pub fn endings(&self) -> Vec<String> {
        self.extension_to_language.keys().cloned().collect()
    }

    /// How long it may take until it answers for the first time.
    pub fn limit(&self) -> Duration {
        Duration::from_millis(self.startup_timeout.unwrap_or(START))
    }

    /// What it is told as it starts.
    pub fn options(&self) -> Value {
        let usual = usual(&self.command).cloned().unwrap_or_default();
        over(usual.options, self.initialization_options.clone())
    }
}

/// `own` over what is in `all`, as deep as both are objects.
fn over(all: Value, own: Value) -> Value {
    match (all, own) {
        (Value::Object(mut all), Value::Object(own)) => {
            for (key, own) in own {
                let was = all.remove(&key).unwrap_or_default();
                all.insert(key, over(was, own));
            }
            Value::Object(all)
        }
        (all, Value::Null) => all,
        (_, own) => own,
    }
}

/// All that these plugins name.
#[must_use]
pub fn of<'a>(plugins: impl IntoIterator<Item = &'a Plugin>) -> Vec<Known> {
    let of_one = |plugin: &'a Plugin| {
        let all = plugin.code_servers().into_iter();
        all.filter_map(move |(name, entry)| Known::of(plugin, name, entry))
    };
    plugins.into_iter().flat_map(of_one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::plugins::in_folder;
    use serde_json::json;

    #[test]
    fn a_plugin_names_servers_in_a_file_or_its_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("p");
        std::fs::create_dir_all(at.join(".claude-plugin")).unwrap();
        let write = |name: &str, value: Value| {
            std::fs::write(at.join(name), value.to_string()).unwrap();
        };
        let rust = json!({ ".rs": "rust" });
        write(
            ".lsp.json",
            json!({ "ra": { "command": "${CLAUDE_PLUGIN_ROOT}/rust-analyzer",
                "extensionToLanguage": rust,
                "initializationOptions": { "procMacro": { "enable": true } } } }),
        );
        write(
            ".claude-plugin/plugin.json",
            json!({ "name": "p", "lspServers": {
                "far": { "command": "x", "extensionToLanguage": rust, "transport": "socket" },
                "none": { "command": "x" },
                "go": { "command": "gopls", "extensionToLanguage": { ".go": "go" },
                    "startupTimeout": 5 } } }),
        );
        let plugin = in_folder("p", at.clone(), dir.path().to_owned());
        let all = of([&*plugin]);
        let names: Vec<&str> = all.iter().map(|one| one.name.as_str()).collect();
        assert_eq!(
            names,
            ["go", "ra"],
            "one speaks over a socket, one says no language"
        );
        assert_eq!(all[0].limit(), Duration::from_millis(5));
        assert_eq!(all[0].options(), Value::Null);
        assert_eq!(all[0].endings(), [".go"]);
        assert!(all[1].command.starts_with(&*at.to_string_lossy()));
        let options = all[1].options();
        assert_eq!(options.pointer("/procMacro/enable"), Some(&json!(true)));
        assert_eq!(options.pointer("/checkOnSave"), Some(&json!(false)));
    }
}
