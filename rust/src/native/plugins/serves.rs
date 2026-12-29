//! The programs that a plugin names for a session to speak to: MCP servers and language servers.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::Plugin;
use super::parts::each;

/// The servers in a file or a field, whether or not they stand under the word for them.
fn table<'a>(says: &'a Value, key: &str) -> Option<&'a Map<String, Value>> {
    says.get(key).unwrap_or(says).as_object()
}

impl Plugin {
    /// Its servers, by the name that each has in it. A broken file is its own fault, and no reason to
    /// stand still.
    #[must_use]
    pub fn servers(&self) -> BTreeMap<String, Value> {
        self.entries("mcpServers", ".mcp.json")
    }

    /// What is in the `usual` file and what the manifest has under `key`, by name.
    fn entries(&self, key: &str, usual: &str) -> BTreeMap<String, Value> {
        let read = |path: &str| self.file(path).ok().flatten();
        let named = each(self.says.get(key)).into_iter();
        let named = named.filter_map(|part| match part.as_str() {
            Some(path) => read(path),
            None => Some(part.clone()),
        });
        let mut all = BTreeMap::new();
        for part in read(usual).into_iter().chain(named) {
            let servers = table(&part, key).into_iter().flatten();
            let servers = servers.filter(|(_, entry)| entry.is_object());
            all.extend(servers.map(|(name, entry)| (name.clone(), entry.clone())));
        }
        all
    }

    /// The language servers that it names, in the same way.
    #[must_use]
    pub fn code_servers(&self) -> BTreeMap<String, Value> {
        self.entries("lspServers", ".lsp.json")
    }

    /// What `name` stands for in the entry of a server.
    #[must_use]
    pub fn variable(&self, name: &str) -> Option<String> {
        let folder = self.folders().into_iter().find(|(known, _)| known == name);
        folder.map(|(_, at)| at).or_else(|| self.setting(name))
    }

    /// Its folders, by the names that its servers know them by.
    #[must_use]
    pub fn folders(&self) -> [(String, String); 2] {
        [("ROOT", &self.at), ("DATA", &self.data)].map(|(name, at)| {
            let name = format!("CLAUDE_PLUGIN_{name}");
            (name, at.to_string_lossy().into_owned())
        })
    }
}
